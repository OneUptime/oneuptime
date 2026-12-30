# Visión general de los SLO

Un objetivo de nivel de servicio (SLO) es un objetivo de fiabilidad para lo que ejecutas, como «disponible el 99,9 % del tiempo durante 30 días móviles» o «el 99,9 % de las solicitudes de pago tienen éxito». OneUptime mide cada SLO frente a su objetivo cada 5 minutos, así que en lugar de «¿funciona ahora mismo?» puedes responder «¿hemos sido lo bastante fiables, en una ventana que importa a nuestros usuarios, y cuánto margen de fallo nos queda?». El [Glosario](/docs/introduction/glossary#slo) sitúa los SLO junto a las demás palabras que usa OneUptime.

:::cards
- [Crear un SLO](#crear-un-slo): Qué mide, un nombre y un objetivo. Todo lo demás empieza con un valor predeterminado.
- [Monitores y reglas de monitores](/docs/slo/monitor-rules): Elige los monitores que mide un SLO.
- [SLO de solicitudes y latencia](/docs/slo/request-slos): Mide las solicitudes de los servicios, a partir de sus trazas.
- [Presupuestos de errores](/docs/slo/error-budget): Cuánto tiempo de inactividad permite un objetivo y cómo se recupera.
- [Alertas e incidentes de tasa de consumo](/docs/slo/burn-rate-alerts): Avisa a tu equipo cuando el presupuesto se consume demasiado rápido.
:::

## Cómo funciona

Un SLO mide una de dos cosas. Un SLO de disponibilidad de monitores lee las líneas de tiempo de estado de los monitores asociados a él: los mismos datos que muestran tus páginas de estado. Un SLO de solicitudes cuenta las solicitudes que sirven sus servicios, a partir de sus trazas: consulta [SLO de solicitudes y latencia](/docs/slo/request-slos). El resto de esta página describe los SLO de disponibilidad de monitores, y los SLO de solicitudes funcionan igual salvo que se indique lo contrario. A partir de esos datos, OneUptime calcula qué parte de la ventana de cumplimiento fue tiempo bueno, cuánto queda del presupuesto de errores y a qué velocidad se consume. El tiempo con el monitoreo de un monitor desactivado queda fuera: nada comprueba entonces el monitor, así que ese tiempo ni consume presupuesto de errores ni cuenta como tiempo bueno. También queda fuera el tiempo antes de la primera comprobación de un monitor: hasta que algo ha comprobado un monitor, su estado es solo el operativo con el que se crea todo monitor, así que un SLO se mide desde las primeras comprobaciones de sus monitores, y uno cuyos monitores nada ha comprobado todavía no tiene nada que medir hasta que se comprueben. También se excluye el tiempo en que un incidente declarado a mano pausa un monitor sin ponerlo en un estado (consulta [Monitoreo mientras un incidente está abierto](/docs/incidents/declaring-incidents#monitoreo-mientras-un-incidente-está-abierto)).

```mermaid title="De las comprobaciones de los monitores al estado de un SLO"
flowchart TB
    monitors["Monitores asociados al SLO"] --> timeline["Sus líneas de tiempo de estado"]
    timeline --> sli["SLI: parte de tiempo bueno<br/>en la ventana de cumplimiento"]
    sli --> budget["Presupuesto de errores restante"]
    budget --> status["Estado: En buen estado,<br/>En riesgo o Presupuesto agotado"]
    status --> owners["Se notifica a los<br/>propietarios del SLO"]
    timeline --> burn["Tasa de consumo en las<br/>ventanas de cada regla"]
    burn --> rules["Alertas e incidentes<br/>para tu equipo de guardia"]
```

## Conceptos clave

Las palabras que se usan en todo OneUptime están en el [Glosario](/docs/introduction/glossary).

| Término | Significado |
| --- | --- |
| **SLI** (indicador de nivel de servicio) | La medición: el porcentaje de la ventana de cumplimiento en el que los monitores del SLO estuvieron disponibles, o de las solicitudes de sus servicios que fueron buenas. |
| **SLO** (objetivo de nivel de servicio) | Un objetivo para el SLI, por ejemplo «al menos el 99,9 % en los últimos 30 días». |
| **Presupuesto de errores** | El tiempo de inactividad que permite el objetivo: `(100% − target) × window`. Con 99,9 % en 30 días son 43 minutos y 12 segundos. Para un SLO de solicitudes, son las solicitudes malas que permite el objetivo: una de cada 1.000 con 99,9 %. |
| **Tasa de consumo** | La velocidad a la que se gasta el presupuesto comparada con un ritmo uniforme. Con una tasa de consumo de 1, el presupuesto se agota justo al final de la ventana. |

Un presupuesto de errores convierte la fiabilidad en algo que puedes gastar. Si queda mucho, publica más rápido y asume riesgos; si queda poco, frena e invierte en estabilidad. El SLO le da a esa conversación una cifra que todos ven.

## Crear un SLO

Necesitas un rol que pueda crear SLO: Propietario del proyecto, Administrador del proyecto o un rol personalizado con el permiso Create Service Level Objective.

:::steps
### Abrir los SLO

Abre **SLO** desde el menú **Productos** de la barra superior. Está en el primer grupo, junto a monitores e incidentes. Haz clic en **Crear Objetivo de nivel de servicio**.

### Elegir qué mide

En **Qué mide**, deja **Disponibilidad de monitores** para medir la parte del tiempo en la que los monitores están disponibles. Para medir en su lugar las solicitudes de unos servicios, elige **Éxito de solicitudes** o **Latencia de solicitudes** y selecciona sus **Servicios**: consulta [SLO de solicitudes y latencia](/docs/slo/request-slos). Elige **Métrica** para contar los eventos buenos de un contador o un histograma que envían tus servicios: consulta [SLO a partir de una métrica](/docs/slo/request-slos#slo-a-partir-de-una-métrica). Haz clic en **Siguiente**.

### Ponerle nombre y fijar un objetivo

Escribe un **Nombre**, por ejemplo «API Availability», y un **Objetivo (%)**: la parte del tiempo, o de las solicitudes, que debe ser buena. El objetivo empieza en `99.9`. Debe ser mayor que 0 y como máximo 99,999, porque un objetivo del 100 % no deja presupuesto de errores que seguir.

### Revisar los valores predeterminados en Más campos

**Más campos** está plegado, con una línea que explica lo que hacen sus valores predeterminados: el SLO se mide sobre una ventana móvil de 30 días y pasa a estar en riesgo cuando queda menos del 20 % de su presupuesto de errores. Despliégalo para cambiar cualquiera de los campos de la tabla de abajo.

### Guardar el SLO

Haz clic en **Crear Objetivo de nivel de servicio**. OneUptime abre el nuevo SLO. La **Vista general** de un SLO de disponibilidad de monitores muestra **Elige qué mide este SLO**, porque todavía no tiene monitores.

### Asociar monitores

En un SLO de disponibilidad de monitores, haz clic en **Crear una regla de monitores** para asociar todos los monitores que coincidan, ahora y en el futuro, o en **Añadir monitores** para elegirlos a mano. Consulta [Monitores y reglas de monitores](/docs/slo/monitor-rules).

### Ver llegar las primeras cifras

OneUptime evalúa los SLO habilitados cada 5 minutos. El SLI, el presupuesto de errores y el gráfico de consumo aparecen tras la primera evaluación que tiene monitores que medir, o solicitudes que contar.
:::

Los campos de **Más campos**:

| Campo | Qué defines | Predeterminado |
| --- | --- | --- |
| **Descripción** | Para qué sirve el SLO. | Vacío |
| **Umbral de riesgo (%)** | La parte del presupuesto de errores restante en la que el SLO pasa a **En riesgo**. Un número entero de 0 a 100. | 20 |
| **Tipo de ventana** | **Móvil**: los últimos N días, que se recuperan a medida que el tiempo de inactividad antiguo sale de la ventana. **Mes natural**: cada mes por separado, que se reinicia el día 1. | **Móvil** |
| **Ventana (días)** | Solo ventanas móviles: cuántos días mirar hacia atrás, de 1 a 366. Lo habitual es 28 o 30. | 30 |
| **Zona horaria** | Solo meses naturales: la zona horaria en la que empieza y termina cada mes. | UTC |
| **Horario de servicio** | Qué horas cuentan: **Las 24 horas** o **Solo en horario de servicio**, por ejemplo de lunes a viernes de 09:00 a 17:00. Consulta [Horario de servicio](#horario-de-servicio). | **Las 24 horas** |
| **Etiquetas** | Etiquetas para organizar y filtrar los SLO. | Ninguna |

Todo lo que determina cómo mide el SLO empieza con un valor predeterminado que cambias después:

| Ajuste | Un SLO nuevo empieza con | Dónde cambiarlo |
| --- | --- | --- |
| Monitores | Ninguno | **Monitores** o **Reglas de monitores** |
| Estados de inactividad | Todos los estados no operativos del proyecto | **Ajustes** → **Cálculo del tiempo de inactividad** |
| Modo de varios monitores | **Cualquier monitor caído** | **Ajustes** → **Cálculo del tiempo de inactividad** |
| Evaluación | Activada | **Ajustes** → **Evaluación** |
| Reglas de tasa de consumo | Una regla **Fast burn**, una regla **Slow burn** y una regla **Slow leak**, ajustadas a la ventana | **Reglas de tasa de consumo** |

## De qué está hecho un SLO

| Parte | Qué decide |
| --- | --- |
| Qué mide | **Disponibilidad de monitores**, **Éxito de solicitudes** o **Latencia de solicitudes**. |
| Monitores o servicios | De dónde sale el SLI: monitores, asociados a mano o con reglas de monitores (consulta [Monitores y reglas de monitores](/docs/slo/monitor-rules)), o los servicios cuyas solicitudes cuenta un SLO de solicitudes. |
| Objetivo | La parte de tiempo bueno que promete el SLO, mayor que 0 y como máximo 99,999. |
| Ventana de cumplimiento | El periodo sobre el que se miden el SLI y el presupuesto: una ventana móvil de 1 a 366 días o un mes natural. |
| Horario de servicio | Qué horas de ese periodo cuentan: todas, o solo aquellas en las que atiendes a tus clientes. |
| Umbral de riesgo | La parte del presupuesto restante en la que el SLO pasa a **En riesgo**. |
| Estados de inactividad | Qué estados de monitor cuentan como tiempo de inactividad. |
| Modo de varios monitores | Cómo se combina el tiempo de inactividad de varios monitores. |

### Qué estados cuentan como tiempo de inactividad

Cada SLO tiene su propia lista de estados de monitor que cuentan como tiempo de inactividad. Un SLO nuevo empieza con todos los estados del proyecto que no están marcados como operativos, como Degraded y Offline, igual que hacen tus páginas de estado. Cambia la lista en **Ajustes** → **Cálculo del tiempo de inactividad**. Déjala vacía para contar todos los estados no operativos, incluidos los que se añadan más tarde al proyecto.

> [!TIP]
> Mide los mismos monitores de dos formas con dos SLO: un SLO de disponibilidad estricto en el que cuentan tanto Degraded como Offline, y un SLO de caída total más laxo en el que solo cuenta Offline.

### Ventanas de cumplimiento

| Tipo de ventana | Cómo se comporta |
| --- | --- |
| **Móvil** | Mira hacia atrás un número fijo de días desde ahora. El tiempo de inactividad antiguo sale de la ventana, así que el presupuesto vuelve poco a poco. |
| **Mes natural** | Mide desde el primer día del mes, en la zona horaria del SLO (UTC de forma predeterminada). Todo el presupuesto vuelve al empezar cada mes. |

### Horario de servicio

Un SLO cuenta todas las horas de todos los días salvo que le des un horario de servicio: las horas en las que prometes a tus clientes que el servicio funciona, por ejemplo de lunes a sábado de 08:00 a 20:00 y los domingos de 09:00 a 19:00. Entonces una caída de noche no gasta nada del presupuesto de errores, y una noche tranquila no compensa una caída al mediodía.

Elige **Solo en horario de servicio** en **Horario de servicio**, dentro de **Más campos** al crear el SLO, o más tarde en **Ajustes** → **Horario de servicio**. El horario empieza de lunes a viernes de 09:00 a 17:00 en tu propia zona horaria. Cambia los días y las horas, haz clic en **Añadir más horas** para los días con otras horas y elige un calendario de festivos en **Festivos** para que sus festivos no cuenten: consulta [Festivos](/docs/on-call/schedules#festivos).

- **El horario de servicio mide, nunca silencia.** Las comprobaciones, los incidentes, las alertas y las guardias siguen las 24 horas.
- **Cada número es del horario de servicio**: el SLI, el presupuesto de errores, la tasa de consumo, los gráficos y el [Informe mensual](#el-informe-mensual). Una línea junto a ellos dice de qué horario son.
- **La ventana conserva su duración.** Una ventana móvil de 30 días sigue siendo los últimos 30 días, y el presupuesto es una parte del horario de servicio que contiene: consulta [El presupuesto del horario de servicio](/docs/slo/error-budget#el-presupuesto-del-horario-de-servicio).
- **Fuera de él, el SLO se queda quieto.** Sus números, su estado y sus alertas de tasa de consumo abiertas quedan como estaban al terminar el horario de servicio, y siguen con el siguiente.
- **Puedes cambiarlo en cualquier momento.** El SLO y su informe se vuelven a medir con el nuevo horario. Los puntos que ya están en sus gráficos de historial se quedan.
- **Una [comprobación de lanzamiento](/docs/slo/release-checks) no lo tiene en cuenta**, porque un lanzamiento también puede salir mal de noche.

Con la API o Terraform, el horario es `serviceHours`, con la misma forma que el horario laboral de una regla de guardia, junto con `serviceHoursTimezone` y `serviceHoursHolidayCalendarId`: consulta [Valores escritos como JSON](/docs/api-reference/api-reference#valores-escritos-como-json).

### Varios monitores en un SLO

Cuando un SLO mide más de un monitor, su **Modo de varios monitores** decide cómo se combina su tiempo de inactividad. Un SLO nuevo usa **Cualquier monitor caído**.

| Modo | Cómo cuenta el tiempo de inactividad | Úsalo cuando |
| --- | --- | --- |
| **Cualquier monitor caído** | Cualquier momento en que al menos un monitor esté caído cuenta como tiempo de inactividad para todo el SLO. Las caídas que se solapan se cuentan una vez. | Los monitores forman juntos un único servicio: si cualquiera de ellos cae, los usuarios lo notan. |
| **Promedio de segundos del monitor** | El tiempo de inactividad de cada monitor cuenta por separado, promediado sobre todo el tiempo supervisado: SLI = 1 − (segundos caídos de todos los monitores ÷ segundos supervisados de todos los monitores). | Los monitores son una flota de recursos similares y un impacto parcial debe contar parcialmente. |

Por ejemplo, el monitor A está caído de 10:00 a 11:00 mientras el monitor B sigue disponible. **Cualquier monitor caído** registra 60 minutos de inactividad; **Promedio de segundos del monitor** registra el equivalente a 30 minutos, porque uno de dos monitores estuvo caído una hora. En ese modo el presupuesto también se cuenta en segundos-monitor: consulta [Presupuestos de errores](/docs/slo/error-budget).

## Estado del SLO

OneUptime da un estado a cada SLO evaluado:

| Estado | Qué significa |
| --- | --- |
| **En buen estado** | Queda más presupuesto que el umbral de riesgo. |
| **En riesgo** | El presupuesto restante ha bajado al umbral de riesgo o por debajo: el 20 % de forma predeterminada. |
| **Presupuesto agotado** | El presupuesto se ha gastado por completo, o se ha superado. |
| **Esperando** | Todavía no se ha comprobado ninguno de sus monitores: un monitor creado hace un minuto o una sonda autoalojada que no está conectada. Se mide a partir de su primera comprobación. Un SLO que solo se ha medido fuera de su [horario de servicio](#horario-de-servicio) espera al siguiente. |
| **Mal configurado** | El SLO no se puede medir: no tiene monitores, sus monitores ya no existen o todavía no han registrado ningún estado en su ventana, o su objetivo está fuera de rango. Un SLO de solicitudes está mal configurado si no tiene servicios, si no tiene umbral de latencia o mientras sus servicios no hayan servido ninguna solicitud en su ventana. |
| **Pausado** | Todos los monitores que mide están archivados o tienen la supervisión activa desactivada, a mano, por un incidente manual o por un mantenimiento programado. Se reanuda solo en cuanto alguno de ellos vuelve a supervisarse. |

Un SLO desactivado o archivado no se evalúa, así que su estado se queda como estaba; la lista de SLO muestra en su lugar una etiqueta **Deshabilitado** o **Archivado**. Se notifica a los propietarios de un SLO cuando el estado cambia a **En riesgo** o **Presupuesto agotado**: consulta [Presupuestos de errores](/docs/slo/error-budget). Una regla también puede publicar los cambios de estado en Slack, Microsoft Teams, Mattermost o Matrix: consulta [Cambios de estado](/docs/slo/error-budget-policy#cambios-de-estado).

## La lista de SLO

La página **SLO** muestra cada SLO no archivado, con su estado, SLI, presupuesto restante, tasa de consumo, objetivo, ventana, monitores, etiquetas y propietarios. Su columna **Qué mide** muestra los servicios de un SLO de solicitudes donde muestra los monitores de un SLO de disponibilidad, y el filtro **Servicios** encuentra los SLO que miden un servicio.

- Los mosaicos sobre la lista cuentan los SLO por estado: **En buen estado**, **En riesgo**, **Presupuesto agotado**, **Esperando**, **Mal configurado**, **Pausado** y **Deshabilitado**. Aparecen en cuanto hay un SLO que no está archivado. Haz clic en un mosaico para ver solo esos SLO, y otra vez para verlos todos.
- Selecciona SLO para añadir o quitar etiquetas y propietarios, activarlos o desactivarlos, darles las [reglas de tasa de consumo recomendadas](/docs/slo/burn-rate-alerts#añadirlas-a-muchos-slo-a-la-vez) que les faltan o la [política de presupuesto de errores recomendada](/docs/slo/error-budget-policy#la-política-recomendada), archivarlos o eliminarlos, todos a la vez.
- El filtro **Despliegues** muestra los SLO cuya política de presupuesto de errores congela los despliegues en este momento, o los que los permiten. Muestra la columna **Despliegues** desde el selector de columnas de la lista para ver desde cuándo está congelado cada uno: consulta [Barrera de despliegue](/docs/slo/error-budget-policy#barrera-de-despliegue).
- La sección **Ajustes** del menú lateral contiene **Reglas de etiquetas** y **Reglas del propietario**, que etiquetan los SLO nuevos y les asignan propietarios: consulta [Reglas de etiquetas y propietarios](/docs/slo/label-and-owner-rules).
- La sección **Avanzado** del menú lateral contiene **Archivado**, la lista de SLO archivados.

## Las páginas de un SLO

Abre un SLO para ver sus páginas en el menú lateral:

| Página | Qué muestra |
| --- | --- |
| **Vista general** | El estado, las cifras principales, el consumo del presupuesto de errores, la actividad reciente, las alertas e incidentes abiertos y las reglas de tasa de consumo. |
| **Métricas** | Las métricas `oneuptime.slo.*` del SLO, su historial a largo plazo del presupuesto de errores y las métricas de los incidentes y alertas que lo afectan. Consulta [Métricas y paneles de SLO](/docs/slo/metrics). |
| **Informe mensual** | Cómo le fue al SLO en cada mes natural y en todo el periodo. Consulta [El informe mensual](#el-informe-mensual). |
| **Incidentes** | Los incidentes que declararon sus reglas de tasa de consumo y su política de presupuesto de errores. El distintivo cuenta los abiertos. |
| **Alertas** | Las alertas que generaron sus reglas de tasa de consumo y su política de presupuesto de errores. El distintivo cuenta las abiertas. |
| **Feed** | Lo que le ha pasado al SLO, como línea de tiempo. Consulta [Feed y registros de auditoría de SLO](/docs/slo/feed-and-audit-logs). |
| **Monitores** | Los monitores que mide, y si cada uno lo asoció una persona o una regla. Solo en los SLO de disponibilidad de monitores. |
| **Reglas de monitores** | Las reglas que asocian los monitores que coinciden. Solo en los SLO de disponibilidad de monitores. |
| **Reglas de tasa de consumo** | Las reglas que generan alertas y declaran incidentes cuando el presupuesto se consume demasiado rápido. |
| **Política de presupuesto de errores** | Lo que el equipo acordó hacer a medida que se agota el presupuesto de errores, y las alertas e incidentes que genera cada nivel de la política. Consulta [Política de presupuesto de errores](/docs/slo/error-budget-policy). |
| **Propietarios** | Los usuarios y equipos que se enteran de sus cambios de estado. |
| **Ajustes** | Qué mide, el objetivo, el periodo de cumplimiento, el horario de servicio, el cálculo del tiempo de inactividad, el interruptor de evaluación y la tarjeta de archivo. |
| **Registros de auditoría** | Quién cambió el SLO, sus reglas y sus propietarios, y cuándo. |
| **Eliminar SLO** | Elimina el SLO para siempre y resuelve las alertas e incidentes de tasa de consumo que tenía abiertos. |

**Monitores** está en la sección **Vista general**, bajo **Vista general**; **Reglas de monitores**, **Reglas de tasa de consumo** y **Política de presupuesto de errores** en una sección **Reglas**; y **Propietarios**, **Ajustes**, **Registros de auditoría** y **Eliminar SLO** en una sección **Avanzado**. **Reglas** y **Avanzado** empiezan plegadas, igual que una sección **Desarrolladores** para gestionar el SLO desde código: haz clic en el título de una sección para abrirla.

Cuando algo impide que un SLO mida, un aviso en la parte superior de cada una de sus páginas dice qué falla y enlaza a la página que lo arregla: consulta [Solución de problemas](#solución-de-problemas).

### La vista general

La **Vista general** responde a «¿estamos dentro del presupuesto?», de arriba abajo:

- **El resumen**: el estado, una frase sobre lo que significa y la descripción. Al lado están **Actualizar** y cuándo se evaluó el SLO por última vez. Debajo están el objetivo, la **Ventana de cumplimiento** (con un indicador de llenado mientras una ventana móvil joven se llena: consulta [Los SLO jóvenes y el indicador de llenado de la ventana](#los-slo-jóvenes-y-el-indicador-de-llenado-de-la-ventana)), el número de monitores (o los servicios de un SLO de solicitudes) y los propietarios, con **Añadir propietarios** para añadir uno allí mismo.
- **Las cifras principales**:
  - **SLI**: la parte de tiempo bueno en la ventana, y cuánto está por encima o por debajo del objetivo.
  - **Presupuesto de errores restante**: un porcentaje, una duración como "Quedan 12 min 30 s de 43 min 12 s" (en un SLO de solicitudes, un número de solicitudes malas) y una barra con una marca en el umbral de riesgo. Cuando el presupuesto se supera, muestra **Presupuesto superado** y por cuánto.
  - **Tasa de consumo**: a qué velocidad se gasta el presupuesto en los últimos 60 minutos, el periodo que usa la regla de consumo rápido predeterminada. Se vuelve ámbar por encima de 1× y roja, con **Se alcanzó el umbral de la regla**, en el umbral más bajo de las reglas de tasa de consumo habilitadas del SLO cuyo periodo es de 6 horas o menos. Una hora dice poco de una regla cuyo periodo abarca días, como **Slow leak**, así que no se compara con una regla de ese tipo.
  - **Autonomía del presupuesto**: cuánto dura el presupuesto a ese ritmo. Consulta [Presupuestos de errores](/docs/slo/error-budget#autonomía-del-presupuesto).
- **Consumo del presupuesto de errores**: el presupuesto restante a lo largo de la ventana actual. Consulta [Presupuestos de errores](/docs/slo/error-budget#consumo-del-presupuesto-de-errores).
- **Actividad reciente**: los últimos elementos del feed del SLO.
- **Detalles del SLO**: el nombre, la descripción y las etiquetas, los únicos ajustes que se editan en la vista general.
- **Alertas e incidentes abiertos**: lo que las reglas de tasa de consumo tienen abierto ahora mismo.
- **Reglas de tasa de consumo**: el umbral de cada regla habilitada junto a la tasa de consumo actual, para las reglas cuyo periodo es de 6 horas o menos, y lo que declara la regla.

Cuando el SLO está en un nivel de su política de presupuesto de errores, la **Vista general** también muestra ese nivel y lo que el equipo acordó hacer en él: consulta [Política de presupuesto de errores](/docs/slo/error-budget-policy).

La tarjeta **Usado por** lista las reglas de tasa de consumo y los niveles de la política de presupuesto de errores que actúan sobre el SLO, y los paneles que lo muestran. Archivar o eliminar el SLO los dice primero: sus reglas y niveles se van con él.

### Ajustes

La página **Ajustes** reúne cómo mide un SLO, una tarjeta para cada cosa:

| Tarjeta | Qué cambias | Conviene saber |
| --- | --- | --- |
| **Qué mide** | **Qué mide**, **Servicios**, **Umbral de latencia (ms)**, **Filtro de solicitudes** y **Métrica**, con **Editar qué mide**. | Tras un cambio, un SLO de solicitudes vuelve a contar sus solicitudes desde el principio. |
| **Objetivo** | **Objetivo (%)** y **Umbral de riesgo (%)**, con **Editar objetivo**. | Muestra el tiempo de inactividad que permite el objetivo, por ejemplo «43 min 12 s de tiempo de inactividad por ventana de 30 días». |
| **Periodo de cumplimiento** | **Tipo de ventana**, **Ventana (días)** y **Zona horaria**, con **Editar periodo**. | Las reglas de tasa de consumo conservan sus umbrales cuando cambia la ventana, así que revísalas después. |
| **Horario de servicio** | Qué horas cuentan, su **Zona horaria del horario de servicio** y los **Festivos** que no cuentan, con **Editar horario de servicio**. | Las 24 horas hasta que lo cambies. Consulta [Horario de servicio](#horario-de-servicio). |
| **Cálculo del tiempo de inactividad** | **Modo de varios monitores** y **Estados de monitor de tiempo de inactividad**, con **Editar cálculo del tiempo de inactividad**. | Solo en los SLO de disponibilidad de monitores. Sin estados se cuentan todos los estados no operativos, incluidos los que se añadan después. |
| **Evaluación** | El interruptor **Evaluar este SLO**, que guarda en cuanto lo cambias. | Al desactivarlo pide confirmación, porque también resuelve las alertas e incidentes de tasa de consumo abiertos del SLO. |
| **Archivar SLO** | **Archivar** o **Desarchivar**. | Consulta [Archivar un SLO](#archivar-un-slo). |

Tras un cambio en lo que mide, el objetivo, el periodo, el horario de servicio o el cálculo del tiempo de inactividad, OneUptime vuelve a evaluar el SLO en su siguiente ejecución.

### El informe mensual

El **Informe mensual** muestra cómo le fue al SLO en cada mes natural de los últimos **3 meses**, **6 meses**, **9 meses** o **12 meses**, o de un año natural. Cada mes muestra su SLI, su tiempo de inactividad (en un SLO de solicitudes, sus solicitudes fallidas o lentas; en un SLO de métrica, sus eventos malos), la parte de su presupuesto de errores que usó y su resultado:

| Resultado | Qué significa |
| --- | --- |
| Cumplido | El mes terminó y su SLI alcanzó el objetivo. |
| No cumplido | El mes terminó sin alcanzar el objetivo, o el mes sigue en curso y ya tiene más tiempo de inactividad del que permite el mes entero. |
| En buen camino | El mes sigue en curso y su SLI hasta ahora alcanza el objetivo. |
| Por debajo del objetivo | El mes sigue en curso y su SLI hasta ahora está por debajo del objetivo. |
| Sin datos | No se midió nada ese mes. |

La fila **Total** mide todo el periodo como uno solo. Un SLO con varios monitores tiene además una tabla **Por monitor**: el SLI propio de cada monitor en cada mes, con primero el monitor que más le costó al SLO. **Descargar CSV** guarda el informe como un archivo para una hoja de cálculo.

No se guarda nada más para el informe. Cada mes se calcula a partir del historial de estado de los monitores al abrirlo, con los monitores, los estados de inactividad y el objetivo del SLO tal como están ahora, así que llega hasta antes de que se creara el SLO. Los meses de un SLO de solicitudes salen de las solicitudes que OneUptime contó para él, y los de un SLO de métrica de los eventos de su métrica, que OneUptime conserva durante 400 días. Los meses siguen la zona horaria del SLO, o UTC si no tiene. En un SLO con [horario de servicio](#horario-de-servicio) solo cuenta ese horario en cada mes, y la página y el archivo dicen cuál es.

La API responde con el mismo informe:

```bash
curl -sS "https://oneuptime.com/api/service-level-objective/<slo-id>/monthly-report?months=12" \
  -H "ApiKey: $ONEUPTIME_API_KEY"
```

Pide con `months` de 1 a 24 meses que terminan con el mes actual, o un año natural con `year`, por ejemplo `year=2025`. En un SLO con horario de servicio la respuesta también lo dice, con `serviceHours` y `serviceHoursTimezone`, y con `serviceHoursExceptHolidays` cuando los festivos quedan fuera.

## Archivar un SLO

Archiva un SLO que ya no mides pero quieres conservar, como un servicio retirado o el objetivo del año pasado. Archívalo desde **Ajustes** → **Archivar SLO**, o selecciona SLO en la lista y elige **Archivar**.

Un SLO archivado:

- se oculta de la lista de SLO, de sus mosaicos de estado y de los selectores y listas de SLO de los paneles;
- no se evalúa: sus cifras se quedan como en la última evaluación, sus reglas de tasa de consumo no se activan y no envía métricas;
- tiene sus alertas e incidentes de tasa de consumo abiertos resueltos;
- conserva sus ajustes, su historial, sus reglas y sus propietarios. Sus reglas de monitores mantienen al día su lista de monitores, así que se reanuda con los monitores correctos.

Los SLO archivados aparecen en la página **Archivado**, en **Avanzado** dentro del menú lateral de la lista de SLO. Selecciónalos ahí y elige **Desarchivar** para recuperarlos: se vuelven a evaluar en la siguiente ejecución, con el SLI y el presupuesto recalculados a partir del historial de sus monitores.

Archivar y desactivar la evaluación son interruptores distintos. Un SLO que estaba desactivado antes de archivarse sigue desactivado al desarchivarlo: vuelve a activarlo con **Activar la evaluación** en su aviso, o con **Evaluar este SLO** en **Ajustes** → **Evaluación**.

| Quieres | Haz esto |
| --- | --- |
| Dejar de medir un tiempo y mantenerlo en la lista | Desactiva la evaluación |
| Retirarlo, pero conservar su historial y sus ajustes | Archívalo |
| Quitarlo para siempre | Elimínalo |

## Los SLO en alertas, incidentes y monitores

Cada alerta e incidente que crea una regla de tasa de consumo está vinculado a su SLO:

- La página de la alerta o del incidente muestra el SLO en **Recursos afectados**, con un enlace a él.
- Las listas de alertas e incidentes muestran el SLO entre los recursos afectados, y el filtro **Recursos afectados** limita una lista a un SLO.
- Las páginas **Alertas** e **Incidentes** del SLO los muestran, y sus distintivos del menú lateral cuentan los abiertos.

OneUptime establece este vínculo cuando una regla crea la alerta o el incidente; no puedes añadirlo a mano, y editar la alerta o el incidente nunca lo quita.

El menú lateral de un monitor también tiene una página **SLO**: los SLO que miden ese monitor, para que sepas qué objetivos dependen de él antes de pausarlo o cambiarlo.

## Los SLO jóvenes y el indicador de llenado de la ventana

Un SLO con ventana móvil más joven que su ventana se mide sobre los datos que existen hasta ahora: un SLO de 30 días creado ayer tiene un día de datos. Su presupuesto de errores empieza pequeño y crece a medida que la ventana se llena, así que sus primeras cifras se mueven más de lo que lo harán después.

Mientras sea así, la **Vista general** lo indica: el resumen muestra un indicador **Ventana llena al 23 %** (**Ventana llena a menos del 1 %** el primer día), y el mosaico **Presupuesto de errores restante** lo repite bajo su cifra. Ambos desaparecen cuando la ventana está llena. Los SLO de mes natural nunca los muestran, porque su presupuesto cubre todo el mes desde el primer día, y tampoco los SLO en modo **Promedio de segundos del monitor**, cuyo presupuesto se cuenta entre varios monitores. Un SLO de solicitudes los muestra mientras OneUptime sigue contando las solicitudes más antiguas de sus servicios: consulta [SLO de solicitudes y latencia](/docs/slo/request-slos#cómo-se-cuentan-las-solicitudes). Un SLO con [horario de servicio](#horario-de-servicio) no muestra ninguno de los dos.

## Solución de problemas

Un aviso en la parte superior de las páginas del SLO dice qué le impide medir:

| Aviso | Qué significa | Qué hacer |
| --- | --- | --- |
| **No hay monitores asociados** | El SLO no tiene monitores, así que no hay nada que medir. | Asocia monitores o crea una regla de monitores. |
| **Esperando la evaluación del SLO** | Hay monitores asociados, pero la última evaluación no tenía datos de estado de ellos. | Comprueba que los monitores se están comprobando. Las cifras aparecen tras la siguiente evaluación con datos. |
| **Esperando la primera comprobación** | Hay monitores asociados, pero todavía no se ha comprobado ninguno: un monitor creado hace un minuto o una sonda autoalojada que no está conectada. | Nada: el SLO se mide a partir de su primera comprobación. Si no llega, abre los monitores para ver por qué. |
| **Esperando al horario de servicio** | Todavía no se ha medido nada durante el [horario de servicio](#horario-de-servicio) del SLO: por ejemplo, se creó después de que terminara ese día. | Nada: se mide a partir del siguiente. |
| **La medición está en pausa** | Todos los monitores que mide están archivados o tienen la supervisión activa desactivada. | Vuelve a activar la supervisión de al menos un monitor, o espera a que termine el mantenimiento. |
| **El objetivo está fuera de rango** | El objetivo no es mayor que 0 y menor que 100. | Fija un objetivo como 99,9 en **Ajustes** → **Objetivo**. |
| **Este SLO está deshabilitado** | La evaluación está desactivada. | Haz clic en **Activar la evaluación**. |
| **Este SLO está archivado** | El SLO está archivado. | Desarchívalo en **Ajustes**. |
| **Aún no evaluado** | El SLO se acaba de crear. | Espera a la primera evaluación, unos minutos como mucho. |
| **No se eligieron servicios** | Un SLO de solicitudes no tiene servicios, así que no tiene solicitudes que contar. | Elige sus servicios en **Ajustes** → **Qué mide**. |
| **No hay umbral de latencia** | Un SLO de latencia de solicitudes no tiene umbral, así que ninguna solicitud puede contar como lo bastante rápida. | Fija el **Umbral de latencia (ms)** en **Ajustes** → **Qué mide**. |
| **Esperando solicitudes** | Ninguno de los servicios de un SLO de solicitudes ha servido todavía una solicitud en su ventana. | Comprueba que los servicios envían trazas a OneUptime. Las cifras aparecen tras la siguiente evaluación que cuenta una solicitud. |
| **No hay métrica que contar** | Un SLO de métrica no tiene ninguna métrica que pueda contar: no se ha elegido ninguna, o falta cómo se distinguen sus eventos buenos. | Elige la métrica, y su condición o su valor de evento bueno, en **Ajustes** → **Qué mide**. |
| **Esperando su métrica** | Ninguno de los servicios de un SLO de métrica ha enviado todavía un evento de su métrica en su ventana. | Comprueba que los servicios envían la métrica a OneUptime, con el nombre que cuenta el SLO. Las cifras aparecen tras la siguiente evaluación que cuenta un evento. |

## Próximos pasos

:::cards
- [Monitores y reglas de monitores](/docs/slo/monitor-rules): Asocia monitores a mano o con reglas.
- [SLO de solicitudes y latencia](/docs/slo/request-slos): Mide las solicitudes de un servicio a partir de sus trazas.
- [Presupuestos de errores](/docs/slo/error-budget): El cálculo del presupuesto, la autonomía y cómo vuelve el presupuesto.
- [Comprobaciones de lanzamiento](/docs/slo/release-checks): Revierte un lanzamiento que consume el presupuesto de errores.
:::
