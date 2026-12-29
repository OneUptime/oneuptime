# Estados y severidades de alertas

Toda alerta lleva un **estado**, en qué punto está tu equipo con ella, y una **gravedad**, cuánto importa. Los estados dirigen lo que hace OneUptime: a quién se sigue avisando, qué cuenta como activo, cuándo se resuelve un episodio. Las gravedades ordenan las alertas, y las reglas pueden coincidir con ellas. Esta página es para quien las configura o se pregunta por qué una alerta avisó o no.

:::cards
- [Los estados predefinidos](#los-estados-predefinidos): Identificado, Reconocido y Resuelto, y qué hace cada uno.
- [Añadir tus propios estados](#añadir-tus-propios-estados): Un paso propio, como "Investigando".
- [Mover una alerta por sus estados](#mover-una-alerta-por-sus-estados): Todas las formas en que cambia un estado.
- [Gravedades](#las-gravedades-predefinidas): Alta y Low, y cómo añadir las tuyas.
:::

## Cómo funciona

Los estados de alerta de un proyecto forman una lista ordenada, y las alertas solo bajan por ella. La posición de un estado decide cómo cuenta una alerta que está en él: aún no reconocida, reconocida o resuelta. Los episodios de alertas recorren la misma lista.

```mermaid title="Las alertas solo bajan por la lista; la posición de un estado decide cómo cuenta"
flowchart TB
    subgraph open["Cuenta como<br/>no reconocida"]
        identified["Identificado"]
    end
    subgraph working["Cuenta como<br/>reconocida"]
        acknowledged["Reconocido"]
        investigating["Investigando<br/>(propio)"]
    end
    subgraph done["Cuenta como<br/>resuelta"]
        resolved["Resuelto"]
        closed["Cerrado<br/>(propio)"]
    end
    identified --> acknowledged
    acknowledged --> investigating
    investigating --> resolved
    resolved --> closed
    identified -. "saltar" .-> resolved
```

El modelo `AlertState` tiene `name`, `description`, `color` y `order`, más tres indicadores: `isCreatedState`, `isAcknowledgedState` y `isResolvedState`. OneUptime lee los indicadores y el orden, nunca el nombre, así que puedes renombrar **Resuelto** como "Cerrado" sin que nada se rompa. El modelo `AlertSeverity` tiene `name`, `description`, `color` y `order`, y ningún indicador.

> [!TIP]
> Ambas listas están en **Alertas → Ajustes**, que empieza plegado en el menú lateral: despliega **Ajustes** para encontrar **Estado de la alerta** y **Gravedad de la alerta**.

## Los estados predefinidos

Todo proyecto nuevo empieza con tres estados de alerta, en este orden:

| Estado           | `order` | Indicador             | Color     | Qué significa                                     |
| ---------------- | ------- | --------------------- | --------- | ------------------------------------------------- |
| **Identificado** | `1`     | `isCreatedState`      | `#fd625e` | El estado en el que empiezan las alertas nuevas.  |
| **Reconocido**   | `2`     | `isAcknowledgedState` | `#ffbf53` | Alguien se está ocupando y los avisos se detienen. |
| **Resuelto**     | `3`     | `isResolvedState`     | `#2ab57d` | La alerta ha terminado y ya no cuenta como activa. |

Los tres estados con indicador llevan la etiqueta **Predefinido** en la página de ajustes. Puedes renombrarlos, cambiarles el color y arrastrarlos, pero conservan su orden, creación antes que reconocimiento antes que resolución, y no se pueden eliminar: su **Eliminar** queda bloqueado y explica por qué. También conservan sus indicadores: un cambio enviado por la API, Terraform o un flujo de trabajo que quitaría un indicador, o se lo daría a un segundo estado, se rechaza, explicando por qué.

## Qué hace cada indicador

| Indicador             | Qué hace OneUptime con él                                                                                                                                                         |
| --------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `isCreatedState`      | Las alertas nuevas empiezan aquí cuando nadie elige otro estado: cada alerta que genera un monitor y cada una que se crea con **Estado inicial** vacío.                          |
| `isAcknowledgedState` | **Reconocer** lleva una alerta aquí. En este estado o en cualquiera posterior, la alerta cuenta como reconocida: sus políticas de guardia dejan de avisar y **Reconocer** ya no se ofrece. |
| `isResolvedState`     | **Resolver** lleva una alerta aquí. En este estado o en cualquiera posterior, la alerta cuenta como resuelta: sale de **Alertas activas**, sus recordatorios se detienen y su episodio puede resolverse. |

## Añadir tus propios estados

Un estado que añades es un paso por el que pasa tu equipo y que los tres predefinidos no nombran: "Investigando", "Mitigado", "Cerrado".

:::steps
### Abrir la lista de estados

Ve a **Alertas → Ajustes → Estados y gravedades → Estado de la alerta**. La tarjeta **Estados de alerta** muestra tus estados en su orden. Cada fila muestra su color y su nombre, cómo **Cuenta como** una alerta que está en él, y su descripción.

### Crear el estado

Haz clic en **Crear Estado de la alerta** y rellena su **Nombre**, **Descripción** y **Color**. El color ya viene elegido: uno que todavía no usa ningún otro estado. El nuevo estado se añade justo encima del estado resuelto, así que mantiene las alertas activas.

### Arrastrarlo a su sitio

Arrastra una fila por su asa para moverla; el nuevo orden se guarda al soltarla. La columna **Cuenta como** se ajusta: por encima del estado reconocido una alerta está **No reconocido**, desde él hacia abajo **Reconocido**, y desde el estado resuelto hacia abajo **Resuelto**.
:::

Un estado que añades no tiene indicador, así que su posición es lo que significa. Pon un paso de mitigación entre **Reconocido** y **Resuelto**, y un paso de triaje por encima de **Reconocido**. Un estado situado por debajo de **Resuelto** cuenta como resuelto en todas partes.

Llevas una alerta a un estado propio desde la cabecera de la alerta. Una vez reconocida la alerta, el botón principal es el siguiente estado de tu orden, **Marcar como {{state}}**, con **Resolver** al lado, y la flecha del botón principal muestra todos los demás estados posteriores al actual, en **Cambiar el estado a**. Su confirmación se titula **Marcar alerta como {{state}}**, con el nombre del estado dentro.

> [!NOTE]
> En OneUptime Cloud, añadir o cambiar estados y gravedades de alerta requiere el plan **Growth** o superior. Cualquier plan puede leerlos, usarlos y eliminar un estado que hayas añadido.

## Limitar un estado a algunas alertas

Algunos pasos son de un solo tipo de alerta: "Renovación solicitada" significa algo en un certificado que caduca y nada en un disco lleno. Dale una etiqueta a un estado así y solo se ofrecerá en las alertas que tengan esa etiqueta.

:::steps
### Etiquetar las alertas

Ve a **Alertas → Reglas → Reglas de etiquetas** y crea una regla. En el paso **Coincidencia**, elige **Solo las alertas que cumplen las condiciones** y pon la condición en **Tipo de monitor**, **Es igual a**, **Certificado SSL**. En el paso **Etiquetas**, elige la etiqueta que se va a añadir. Una regla también puede coincidir con un solo monitor o con las etiquetas de un monitor: consulta [Reglas de etiquetas y propietarios](/docs/configuration/label-and-owner-rules).

### Dar la etiqueta al estado

Ve a **Alertas → Ajustes → Estados y gravedades → Estado de la alerta** y edita el estado. En **Más campos**, elige la etiqueta en **Solo para alertas con estas etiquetas**; si hay varias, a una alerta le basta con una. La lista muestra ahora la columna **Se ofrece en** con las etiquetas de cada estado, o **Todas las alertas** si un estado no tiene ninguna.
:::

A una alerta sin la etiqueta ya no se le ofrece el estado: ni en los botones y la barra de progreso de su página, ni en **Cambiar estado** en la lista, ni en su cronología, ni en Slack, Microsoft Teams, Mattermost o la aplicación móvil. Un cambio masivo deja esa alerta como está y dice por qué. Cuando creas una alerta, **Estado inicial** ofrece el estado en cuanto eliges la etiqueta.

- **Los estados predefinidos son para todas las alertas.** Reconocer y resolver, a mano o automáticamente, funciona desde cualquier estado.
- **Una alerta se queda en el estado en que está**, aunque pierda la etiqueta, y avanza desde ahí.
- **Los filtros siguen mostrando todos los estados**, para que encuentres las alertas de cualquiera de ellos.
- **Un episodio se rige por sus propias etiquetas**, que puede añadir una regla de la pestaña **Reglas de episodios**. Sus alertas cambian con él, tengan las etiquetas que tengan.
- **Si eliminas la etiqueta**, también desaparece del estado. Un estado que se queda sin etiquetas vuelve a ofrecerse en todas las alertas.
- **Las etiquetas deciden qué se ofrece, no qué se permite.** La API, Terraform y los flujos de trabajo pueden llevar una alerta a cualquier estado posterior. En la API, las etiquetas son el campo `onlyForLabels` del estado.

## El orden se impone

Cada cambio de estado de una alerta se comprueba contra la lista, lo haga quien lo haga: el panel, Slack, Microsoft Teams, la API, Terraform, un flujo de trabajo o el propio OneUptime.

- **Los retrocesos se rechazan**, con un mensaje que nombra ambos estados: "Alert cannot transition to Acknowledged state from Resolved state because Acknowledged is before Resolved in the order of alert states."
- **Pasar al estado en el que ya está se rechaza**: "Alert state cannot be same as previous state."
- **Los selectores solo ofrecen los estados posteriores al actual**, así que a nadie se le ofrece un cambio que se rechazaría.

Los episodios de alertas se rigen por la misma lista, con sus propios mensajes ("Episode cannot transition to …"). El único paso de vuelta hacia arriba en la lista es del propio OneUptime: una regla de agrupación que reabre un episodio resuelto hace poco. Para corregir un estado puesto por error, elimina su fila en la página **Cronología de estados** de la alerta; la alerta vuelve al estado de su última fila restante. Si entonces la alerta ya no está reconocida, los avisos continúan donde se detuvieron: cada política de guardia avisa a su siguiente nivel, y las personas cuyas reglas todavía tienen algo que enviar lo reciben.

## Las gravedades predefinidas

Todo proyecto nuevo empieza con dos gravedades de alerta, de la más grave a la menos:

| Gravedad | `order` | Color     | Descripción predefinida                                                           |
| -------- | ------- | --------- | --------------------------------------------------------------------------------- |
| **Alta** | `1`     | `#b70400` | Issues causing very high impact to customers. Immediate attention is required.    |
| **Baja**  | `2`     | `#ffbf53` | Issues causing low impact to customers.                                           |

Los incidentes empiezan con tres gravedades y las alertas con dos. Cuando la plantilla de una recomendación de monitor dice **Crítico** o **Advertencia**, OneUptime la asigna a tu primera y segunda gravedad de alerta, que en un proyecto nuevo son **Alta** y **Baja**.

## Editar las gravedades

Ve a **Alertas → Ajustes → Estados y gravedades → Gravedad de la alerta**. La tarjeta **Gravedades de alerta** las muestra de la más grave a la menos; arrastra una fila para cambiar su rango. **Crear Gravedad de la alerta** añade una al final de la lista, la menos grave, con los mismos **Nombre**, **Descripción** y **Color** que un estado.

El rango decide qué gravedad gana allí donde OneUptime las compara: la gravedad de un episodio sube hasta la de la alerta más grave que se le une. Las gravedades no tienen indicadores ni bloqueo de eliminación: cualquier gravedad se puede eliminar, incluidas las dos predefinidas.

Una gravedad no avisa a nadie por sí sola. Para avisar según la gravedad, añade una regla de guardia cuyas **Gravedades de alerta** coincidan con ella: consulta [Reglas y ajustes de alertas](/docs/alerts/settings). Cambiar la gravedad de una alerta escribe una entrada en su feed y vuelve a comprobar su regla de recordatorio.

## Archivar un estado o una gravedad

Archive un estado o una gravedad que su equipo ya no deba usar, en lugar de eliminarlo. Archivar no cambia ninguna alerta. Eliminar un estado quita sus filas del historial de cada alerta, y una gravedad no se puede eliminar mientras haya alertas que la tengan.

- **Archivar** está en el menú **⋯** de la fila. Primero pide confirmación y enumera las reglas, mediciones, criterios de monitor y flujos de trabajo configurados para usar el valor: lo siguen usando hasta que los cambie.
- **Las reglas de guardia de cada persona se mantienen.** Para una gravedad, el diálogo también dice cuántas personas tienen reglas de guardia para ella. Esas reglas se quedan como están, así que las alertas que la tienen siguen avisando a esas personas. En la página **Cómo contactarme** de cada persona, la gravedad archivada aparece al final, marcada como **Archivado**: sus reglas se pueden cambiar o eliminar, pero no se pueden añadir nuevas.
- **Nadie puede volver a elegirlo.** **Cambiar estado**, la cabecera de la alerta, Slack, Microsoft Teams, las reglas y los criterios de monitor lo omiten. La API, Terraform y MCP lo rechazan, indicando el valor y dónde desarchivarlo.
- **Las alertas lo conservan.** Una alerta que lo tiene lo conserva en cada edición posterior, su cronología de estados lo sigue mostrando y puede seguir filtrando por él.
- **Los valores archivados se listan aparte**, en la sección plegada **Estados de alerta archivados** o **Gravedades de alerta archivadas** bajo la tabla, con quién archivó cada uno y cuándo. **Desarchivar** devuelve uno tal como estaba.
- **Algunos no se pueden archivar.** Los estados creado, reconocido y resuelto, y la última gravedad sin archivar del proyecto. Su **Archivar** está bloqueado, con el motivo.

**Eliminar** dice primero lo que haría. Mientras haya alertas o episodios con el valor, la eliminación se rechaza y el diálogo los enumera. En caso contrario, enumera lo que cambiaría la eliminación y ofrece **Archivar en su lugar**. Para eliminar varias a la vez, selecciónelas y elija **Eliminar** en **Acciones masivas**: el diálogo dice primero lo mismo de todas, las que no se pueden eliminar se quedan como están y el resto se elimina.

## Mover una alerta por sus estados

| Forma                       | Dónde                                                                                     | Qué pregunta                                                                                                                         |
| --------------------------- | ----------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------ |
| **Botones de la cabecera**  | La cabecera de la alerta: **Reconocer**, **Marcar como {{state}}** y **Resolver**, y **Cambiar el estado a** en la flecha del botón principal | Una breve confirmación, **Reconocer alerta**, **Resolver alerta** o **Marcar alerta como {{state}}**, con una nota opcional en **Añadir una nota privada**. Al resolver, también se pliega una causa raíz opcional en **Añadir la causa raíz**. |
| **Cronología de estados**   | **Cronología de estados** en el menú lateral de la alerta                                 | Una fila que añades a mano, con **Estado de la alerta** y **Comienza en**.                                                            |
| **Fila de la lista** | El menú **⋯** de la fila de una alerta en la lista de alertas: **Reconocer**, **Resolver** y **Cambiar estado** | La confirmación de la cabecera, con el nombre de la alerta. Una alerta que otro cambio ya movió se deja como está, y el diálogo dice por qué. No pide la causa raíz. |
| **Cambio masivo**           | **Reconocer**, **Resolver** o **Cambiar estado** sobre una selección en la lista de alertas                              | El estado y una nota privada que se añade a cada alerta. Las alertas que ya están en ese estado o después se omiten.                  |
| **Automáticamente**         | Un monitor, un episodio, un incidente vinculado o tu propio código                        | **Resolver alerta automáticamente** en los criterios de un monitor, el cambio de estado de un episodio, los interruptores de incidente de [Alertas vinculadas](/docs/incidents/linked-alerts) o una fila creada en `/api/alert-state-timeline`. |

La cabecera ofrece **Reconocer** y **Resolver** mientras la alerta aún no está reconocida. Cuando ya lo está, el botón principal es el siguiente estado de tu orden, con **Resolver** al lado, o solo **Resolver** cuando ningún otro estado va antes. Una alerta resuelta no muestra ni **Reconocer** ni **Resolver**. Quien, por su rol, no puede cambiar el estado de la alerta ve los botones bloqueados y ningún menú de otros estados: al señalar uno, se nombran los permisos que se lo permitirían.

## Qué hace reconocer

Una alerta está reconocida desde el momento en que pasa a tu estado reconocido o a cualquier estado posterior, incluido uno resuelto. Entonces:

- **La guardia deja de avisar por ella.** Sus políticas de guardia no avisan al siguiente nivel.
- **Reconocer ya no se ofrece**, ni en la cabecera ni en Slack y Microsoft Teams, donde un botón pulsado demasiado tarde dice quién llegó primero y cuándo, como "Alert ALT-7 was already acknowledged by Simon Lee at 6:07 PM." Quien responda a su aviso después de eso ve su aviso reconocido, y la alerta se queda donde está.
- **Se fija el tiempo hasta el reconocimiento**, a partir del primero de esos cambios: el primer recuadro de la **Vista general** y una medición que termina cuando **Se reconoce la alerta**.
- **La lista de alertas dice quién la reconoció**, en su columna **Reconocido por** o, donde la lista no tiene sitio para ella, bajo el estado de la alerta: quien hizo ese primer cambio, desde el panel, la aplicación móvil, un aviso, Slack o Microsoft Teams. Una clave de API, un flujo de trabajo o el propio OneUptime aparecen como tales. Una alerta resuelta antes de que nadie la reconociera nombra a la persona que la resolvió, o a nadie si no fue una persona, y una que vuelve a estar abierta no nombra a nadie. El filtro **Reconocido por**, encima de la lista, encuentra las alertas que reconoció una persona.

## Qué hace resolver

Una alerta está resuelta cuando pasa a tu estado resuelto o a cualquier estado posterior. Entonces:

- **Sale de Alertas activas** y del recuento del menú lateral.
- **Sus recordatorios se detienen**, diga lo que diga su regla de recordatorio.
- **Su episodio puede resolverse.** Un episodio se resuelve solo cuando todas sus alertas están resueltas. Consulta [Episodios de alertas y reglas de agrupación](/docs/alerts/episodes).
- **Su monitor puede generar una alerta nueva.** Un criterio mantiene una sola alerta abierta a la vez; una vez resuelta, la siguiente coincidencia abre otra.

Pasar de **Resuelto** a un estado posterior, "Cerrado" por ejemplo, no cambia nada de esto: la alerta ya estaba resuelta.

## Escribir la causa raíz al resolver

Al resolver la alerta desde su cabecera, con **Resolver** o con **Cambiar el estado a** un estado resuelto, la confirmación pliega una **Causa raíz** opcional en **Añadir la causa raíz**: por qué ocurrió. Lo que escribas ahí pasa a ser la causa raíz de la alerta, como si lo hubieras escrito en su página **Causa raíz**, y la investigación de la alerta que hace OneUptime AI se califica según ella (consulta [Cómo le va a OneUptime AI](/docs/ai/ai-sre#cómo-le-va-a-oneuptime-ai)). Si lo dejas vacío, la alerta se resuelve como antes y conserva la causa raíz que tiene.

Escribirla requiere permiso para editar la alerta, aparte del permiso para cambiar su estado: a quien no lo tiene no se le ofrece **Añadir la causa raíz**, y un cambio de estado que envíe con una causa raíz se rechaza entero, así que la alerta conserva su estado. Por la API, envíala con la fila que creas en `/api/alert-state-timeline`, como `writtenRootCause` en `miscDataProps`.

## La cronología de estados

La página **Cronología de estados** de la alerta es el registro de cada estado en el que ha estado. Su tarjeta los dibuja como una cronología: una banda con cada estado tan largo como duró y, debajo, cada cambio, del más reciente al más antiguo. **Tabla**, en la cabecera de la tarjeta, los muestra en filas, con **Estado de la alerta**, **Comienza en**, **Termina en** y **Duración**.

- **Ver causa** muestra la causa raíz registrada con ese cambio.
- **Ver registros** muestra lo que OneUptime registró cuando la alerta cambió, como la comprobación del monitor que lo provocó. Cuando el cambio tiene más de 90 días, solo muestra el resumen de esa comprobación, salvo que un servidor autoalojado conserve las comprobaciones completas más tiempo: consulte [Retención de datos](/docs/telemetry/data-retention).

Las filas se pueden añadir y eliminar, pero no editar, y una alerta siempre conserva al menos una. Eliminar la última fila devuelve la alerta al estado de la fila anterior.

> [!WARNING]
> Eliminar una fila reescribe el historial de la alerta y cada medición calculada a partir de él. Úsalo para corregir un error, no para ordenar.

## La lista Alertas activas

**Alertas → Alertas activas** contiene cada alerta cuyo estado está por encima de tu estado resuelto, y nada más lo decide: ni la gravedad, ni la antigüedad, ni si alguien la reconoció. La insignia roja a su lado en el menú lateral cuenta las mismas alertas.

Así que un estado propio por encima de **Resuelto** mantiene las alertas en la lista, y uno por debajo las saca, como hace resolver. **Episodios activos** funciona igual para los episodios.

## Próximos pasos

:::cards
- [Visión general de las alertas](/docs/alerts/index): De dónde vienen las alertas y cómo trabaja tu equipo con ellas.
- [Episodios de alertas y reglas de agrupación](/docs/alerts/episodes): Cómo el estado de un episodio mueve sus alertas.
- [Reglas y ajustes de alertas](/docs/alerts/settings): Avisar y recordar según la gravedad.
- [Estados y severidades de incidentes](/docs/incidents/states-and-severities): El mismo ciclo de vida, para incidentes.
:::
