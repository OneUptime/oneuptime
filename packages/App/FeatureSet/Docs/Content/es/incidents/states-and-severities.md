# Estados y severidades de incidentes

Todo incidente lleva dos clasificaciones: un **estado**, que dice en qué punto está tu respuesta, y una **gravedad**, que dice cuánto duele. Esta página explica qué hace cada estado, cómo añadir los tuyos y cómo se ordenan las gravedades, para quien configura incidentes o quiere saber por qué uno avisó o no, se resolvió o no, o apareció o no en una página de estado.

:::cards
- [Añadir tus propios estados](#añadir-tus-propios-estados): Modela tu respuesta, y mira cómo cuenta cada estado.
- [Qué hace reconocer](#qué-hace-reconocer): Los avisos se detienen y el SLA se marca como respondido.
- [Qué hace resolver](#qué-hace-resolver): Se devuelven los monitores y se cierra el SLA.
- [Avisar a los suscriptores](#avisar-a-los-suscriptores-de-la-página-de-estado-de-un-cambio-de-estado): Las barreras que supera un cambio de estado antes de que una página de estado se entere.
:::

## Cómo funciona

En el panel, estados y gravedades se parecen: ambos se muestran como etiquetas de color en la lista de incidentes y como un punto de color delante del nombre allí donde eliges uno, y ambos son listas propias del proyecto que puedes renombrar y recolorear. Pero hacen trabajos muy distintos.

Los estados dirigen el comportamiento. Tres indicadores booleanos en las filas de estado, junto con el orden de los estados, deciden qué incidentes cuentan como activos, qué botones aparecen en la cabecera del incidente, cuándo se detiene el reloj del SLA y cuándo desaparece el incidente de tu página de estado. Las gravedades no dirigen nada por sí mismas: son etiquetas que describen el impacto, y en las que otras reglas pueden basarse.

```mermaid title="Los incidentes solo bajan por la lista; la posición de un estado decide cómo cuenta"
flowchart TB
    subgraph open["Cuenta como no reconocido"]
        identified["Identificado"]
    end
    subgraph working["Cuenta como reconocido"]
        acknowledged["Reconocido"]
        mitigated["Mitigated (personalizado)"]
    end
    subgraph done["Cuenta como resuelto"]
        resolved["Resuelto"]
        closed["Closed (personalizado)"]
    end
    identified --> acknowledged
    acknowledged --> mitigated
    mitigated --> resolved
    resolved --> closed
    identified -. "saltar pasos" .-> resolved
```

El modelo `IncidentState` tiene `name`, `description`, `color` y `order`, más tres booleanos: `isCreatedState`, `isAcknowledgedState` e `isResolvedState`. Todo lo que el producto hace con los estados se basa en esos booleanos y en `order`, nunca en el nombre del estado. Por eso puedes renombrar **Resuelto** como «Closed» sin que nada se rompa: el indicador viaja con la fila.

El modelo `IncidentSeverity` tiene `name`, `description`, `color` y `order`, y nada más. No hay indicadores. Nada en OneUptime trata por sí solo **Incidente crítico** de forma distinta a **Incidente menor**: la gravedad solo importa allí donde apuntas algo a ella, como el criterio de coincidencia **Gravedades de incidente** de una regla de guardia.

Algunas reglas rápidas:

- **Elige la gravedad para comunicar el impacto**: se muestra en la lista de incidentes, en la **Vista general** del incidente, y es un campo obligatorio cuando declaras un incidente.
- **Elige los estados para modelar tu proceso**: los pasos de respuesta que de verdad recorres, en el orden en que los recorres.
- **No codifiques la urgencia en los estados**: un estado llamado «Critical» no avisaría a nadie. Eso lo hace la gravedad junto con una regla de guardia.

> [!TIP]
> Ambas listas se crean al crear tu proyecto, y ambas se editan en **Incidentes → Ajustes**. Esa sección del menú lateral de Incidentes está plegada por defecto, así que despliega **Ajustes** antes de buscarlas.

## Los estados iniciales

Con el proyecto se crean tres estados, en este orden. La creación es idempotente: un estado solo se añade cuando no existe ya uno con ese nombre.

| Estado            | `order` | Indicador             | Color     | Qué significa                                      |
| ----------------- | ------- | --------------------- | --------- | -------------------------------------------------- |
| **Identificado**  | `1`     | `isCreatedState`      | `#fd625e` | El estado en el que entran los incidentes nuevos.  |
| **Reconocido**    | `2`     | `isAcknowledgedState` | `#ffbf53` | Alguien ha tomado el incidente.                    |
| **Resuelto**      | `3`     | `isResolvedState`     | `#2ab57d` | El incidente ha terminado y deja de contar como activo. |

> [!NOTE]
> El primer estado se llama **Identificado**, aunque varias descripciones del producto todavía lo llaman estado «created». Cuando una documentación o una descripción emergente dice «estado de creación», se refiere al estado que lleva `isCreatedState`; en un proyecto recién creado, es **Identificado**.

## Qué hace de verdad cada indicador de estado

| Indicador             | Propósito                                                                                                                                                                                            |
| --------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `isCreatedState`      | El estado que recibe un incidente cuando nadie eligió uno, salvo que el proyecto haga empezar reconocidos los incidentes declarados a mano y uno declarado a mano no active ninguna política de guardia: consulta [Incidentes declarados a mano](#incidentes-declarados-a-mano). Si ningún estado del proyecto lleva este indicador, crear un incidente falla con un error que te pide añadir un estado de creación de incidentes desde los ajustes. |
| `isAcknowledgedState` | Marca el estado reconocido del proyecto: aquel al que **Reconocer** lleva un incidente y que da nombre al indicador de reconocimiento. Un incidente en él, en cualquier estado posterior, o resuelto, está reconocido: ya no se le ofrece **Reconocer**, la guardia deja de avisar por él y su SLA se marca como respondido. |
| `isResolvedState`     | Marca el estado resuelto del proyecto: aquel al que **Resolver** lleva un incidente y que muestra el indicador de resolución. Un incidente en él, o en cualquier estado posterior, está resuelto: sale de **Incidentes activos** y de la sección activa de una página de estado, y su SLA se marca como resuelto. |

Un proyecto tiene un estado con cada indicador. Los tres estados marcados llevan la etiqueta **Predefinido** en la página de ajustes; pasa el ratón por encima (o llega a ella con Tab) para leer qué hace OneUptime con el estado. Se pueden renombrar, recolorear y arrastrar, pero:

- **Conservan su orden.** El de creación va antes que el reconocido, y el reconocido antes que el resuelto. Un arrastre que rompería eso —**Resuelto** por encima de **Reconocido**, por ejemplo— se rechaza, las filas vuelven a su sitio y la página dice por qué.
- **No se pueden eliminar.** Su **Eliminar** sigue en el menú de la fila, bloqueado, con el motivo. Una eliminación masiva los omite y los lista como no eliminados. La API también se niega a eliminar el último estado de creación, reconocido o resuelto de un proyecto.
- **Conservan su indicador, y ningún otro estado lo recibe.** Un cambio enviado por la API, Terraform o un flujo de trabajo que quitaría el indicador, o se lo daría también a otro estado, se rechaza, explicando por qué: cambia el nombre del estado que lo tiene. En un proyecto que ya tiene dos estados con el mismo indicador, cuenta el primero en el orden. Ambos se pueden seguir renombrando, recoloreando y moviendo, y a uno de ellos se le puede quitar el indicador.

Como la interfaz lee los nombres de los estados de forma dinámica, renombrar un estado cambia lo que ves en todas partes: los indicadores (**Reconocido en** y **Resuelto en** con los nombres iniciales), la confirmación **Marcar incidente como …** de un estado personalizado y la etiqueta de la lista de incidentes siguen el nombre que diste a la fila.

## Incidentes declarados a mano

Todo incidente nuevo empieza en tu estado de creación y espera ahí a que alguien lo reconozca. Cuando declaras uno tú mismo, lo normal es que seas tú quien responde: pasas a ser su Comandante de incidente al declararlo, y reconocerlo es un clic más. Un proyecto puede hacer que esos incidentes empiecen ya reconocidos.

:::steps
1. Abre **Incidentes → Ajustes → Estados y gravedades → Estado del incidente** (`/dashboard/{projectId}/incidents/settings/state`).
2. Bajo la lista de estados, activa **Iniciar como reconocidos los incidentes declarados manualmente**. El interruptor se guarda en cuanto lo cambias.
:::

Está desactivado en todos los proyectos hasta que lo actives, así que una actualización nunca cambia a quién se avisa. Solo los Propietarios del proyecto y los Administradores del proyecto pueden cambiarlo; para todos los demás, el interruptor está bloqueado y dice qué permiso necesita.

Mientras está activado, un incidente declarado a mano —con **Declarar incidente**, desde donde lo abras, o con el formulario de incidente de Slack o Microsoft Teams— empieza en tu estado reconocido cuando se cumplen estas dos condiciones:

- **No tiene ningún estado elegido**, ni por ti ni por la plantilla desde la que se declara. Un estado elegido prevalece, como siempre.
- **No activa ninguna política de guardia**, ni elegida por ti ni por su plantilla. Elige una política y el incidente empieza en tu estado de creación, como antes, para que la política avise a sus personas.

Al empezar reconocido, no avisa a nadie: como en cualquier incidente [declarado ya reconocido](/docs/incidents/declaring-incidents#declarado-ya-reconocido-o-resuelto), no se ejecuta ninguna política de guardia, ni siquiera una que añada una regla de guardia. Su SLA empieza ya marcado como respondido, y su tiempo hasta el reconocimiento es cero, un valor que también cuenta en tu MTTA.

**Declarar incidente** lo indica antes de que declares: bajo **Estado inicial**, bajo **Política de guardia** mientras no hay ninguna elegida, y en el resumen, que entonces siempre lista **Estado inicial**. Nunca rellena **Estado inicial** por ti: un estado elegido ahí prevalece, así que las políticas de guardia que eligieras en el último paso no avisarían a nadie. Slack y Microsoft Teams lo dicen bajo sus políticas de guardia, y en el mensaje que confirma el incidente.

Los incidentes que nadie declara a mano —abiertos por monitores o por reglas de incidentes de alertas, mediante la API, Terraform, flujos de trabajo o formularios, desde un caso de seguridad, o por OneUptime AI— empiezan en tu estado de creación, como antes. En la API, el interruptor es el campo `startIncidentsDeclaredByHandAcknowledged` del proyecto.

## Añadir tus propios estados

Un estado que añades es un paso de tu respuesta que los tres iniciales no nombran: «Investigating», «Mitigated», «Monitoring», «Closed».

:::steps
### Abrir la lista de estados

Ve a **Incidentes → Ajustes → Estados y gravedades → Estado del incidente**. La tarjeta **Estados de incidente** lista tus estados en su orden, una fila cada uno: un asa para arrastrarlo, su color y su nombre, cómo **Cuenta como** un incidente en él, y su descripción. La frase bajo el título lo dice claramente: los incidentes solo bajan por esta lista.

### Crear el estado

Haz clic en **Crear Estado del incidente**, en la cabecera de la tarjeta, y rellena el formulario (campos abajo). El nuevo estado se añade **justo por encima del estado resuelto**: donde va la mayoría de los estados, y nunca por debajo, donde contaría silenciosamente como resuelto.

### Arrastrarlo a su sitio

Arrastra una fila por su asa para moverla. El nuevo orden se guarda al soltarla; no hay número de orden que escribir. Con el teclado, pon el foco en el asa, pulsa Espacio, muévela con las flechas y vuelve a pulsar Espacio. La columna **Cuenta como** se actualiza al soltar la fila.
:::

**Editar** abre el mismo formulario que crear. El ID del estado está en **Mostrar ID** en el menú de la fila.

| Campo           | Obligatorio | Qué hace                                                                                                                                                                                                                                                           |
| --------------- | ----------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Nombre**      | Sí          | Al menos dos caracteres. El texto de ejemplo sugiere algo como «Investigating».                                                                                                                                                                                    |
| **Descripción** | No          | Texto libre que explica cuándo está un incidente en este estado.                                                                                                                                                                                                   |
| **Color**       | Sí          | Ya elegido cuando se abre el formulario: un color que todavía no usa ningún estado de la lista, para que un estado nuevo nunca salga del mismo rojo que el de arriba. Elige otro de la fila de colores con nombre (Rojo, Naranja, Lima, Verde, Verde azulado, Azul, Índigo, Morado, Magenta, Rosa), o usa **Color personalizado** para un color de marca exacto como `#fd625e`. |
| **Solo para incidentes con estas etiquetas** | No | En **Más campos**, para un estado que has añadido. Con etiquetas, el estado solo se ofrece en los incidentes que tienen alguna de ellas; vacío, en todos los incidentes. Consulta [Limitar un estado a algunos incidentes](#limitar-un-estado-a-algunos-incidentes). |

El color tiñe la etiqueta del estado y el punto delante de su nombre en cada selector de estado: los formularios de declaración y de plantilla, la acción masiva **Cambiar estado**, el menú de estados de la cabecera y las condiciones de reglas y filtros. Todos esos selectores listan los estados en el orden en que los pone esta página.

No puedes definir los tres indicadores desde este formulario: pertenecen a las filas iniciales. Un estado que añades es, por tanto, un estado sin indicador, lo que tiene tres consecuencias que conviene planificar:

- **Su posición decide cómo cuenta.** La columna **Cuenta como** lo muestra, y cambia al arrastrar: por encima del estado reconocido, un incidente en él está **No reconocido**; desde el estado reconocido hacia abajo cuenta como **Reconocido**, así que las políticas de guardia dejan de escalarlo; desde el estado resuelto hacia abajo cuenta como **Resuelto**, así que las páginas de estado dejan de mostrarlo como activo.
- **Por encima del estado resuelto, mantiene el incidente activo.** **Incidentes activos** contiene los incidentes cuyo estado actual está por encima del estado resuelto, así que un estado que añadas ahí mantiene el incidente en la lista activa y en el contador de la barra lateral. Un estado arrastrado por debajo del estado resuelto cuenta como resuelto en todas partes —las listas activas, las páginas de estado, los recordatorios y el SLA—, y pasar un incidente a él desde **Resuelto** no es una segunda resolución.
- **Pasas un incidente a él desde la cabecera.** Una vez reconocido el incidente, el botón principal de la cabecera es el siguiente estado de tu orden: un estado tuyo por encima del resuelto aparece como **Marcar como `<state name>`**, con **Resolver** al lado. La flecha del botón principal lista todos los demás estados posteriores al actual, en **Cambiar el estado a**. La confirmación se titula **Marcar incidente como `<state name>`** con un botón de envío **Marcar como `<state name>`**.

> [!TIP]
> Una forma habitual es un paso de mitigación entre el estado reconocido y el resuelto: crea «Mitigated» y queda justo por encima de **Resuelto**, después de **Reconocido**, contando como reconocido. Para un paso de clasificación antes de que nadie haya reconocido el incidente, arrástralo por encima de **Reconocido**.

> [!NOTE]
> En OneUptime Cloud, añadir o cambiar estados y gravedades de incidente requiere el plan **Growth** o superior. Cualquier plan puede leerlos, usarlos y eliminar los que hayas añadido.

## Limitar un estado a algunos incidentes

Algunos pasos son de un solo tipo de incidente: «Autoridad notificada» significa algo en una filtración de datos y nada en una página lenta. Dale una etiqueta a un estado así y solo se ofrecerá en los incidentes que tengan esa etiqueta.

:::steps
### Etiquetar los incidentes

Quien declara el incidente puede elegir la etiqueta, o la añade una regla: en **Incidentes → Reglas → Reglas de etiquetas**, una regla puede coincidir con un incidente por su título, su gravedad, sus monitores, las etiquetas de estos o su **Tipo de monitor**. Consulta [Reglas de etiquetas y propietarios](/docs/configuration/label-and-owner-rules).

### Dar la etiqueta al estado

Ve a **Incidentes → Ajustes → Estados y gravedades → Estado del incidente** y edita el estado. En **Más campos**, elige la etiqueta en **Solo para incidentes con estas etiquetas**; si hay varias, a un incidente le basta con una. La lista muestra ahora la columna **Se ofrece en** con las etiquetas de cada estado, o **Todos los incidentes** si un estado no tiene ninguna.
:::

A un incidente sin la etiqueta ya no se le ofrece el estado: ni en los botones y la barra de progreso de su página, ni en **Cambiar estado** en la lista, ni en su cronología, ni en Slack, Microsoft Teams, Mattermost o la aplicación móvil. Un cambio masivo deja ese incidente como está y dice por qué. Cuando declaras un incidente, **Estado inicial** ofrece el estado en cuanto eliges la etiqueta.

- **Los estados predefinidos son para todos los incidentes.** Reconocer y resolver, a mano o automáticamente, funciona desde cualquier estado.
- **Un incidente se queda en el estado en que está**, aunque pierda la etiqueta, y avanza desde ahí.
- **Los filtros siguen mostrando todos los estados**, para que encuentres los incidentes de cualquiera de ellos.
- **Un episodio se rige por sus propias etiquetas**, que puede añadir una regla de la pestaña **Reglas de episodios**. Sus incidentes cambian con él, tengan las etiquetas que tengan.
- **Si eliminas la etiqueta**, también desaparece del estado. Un estado que se queda sin etiquetas vuelve a ofrecerse en todos los incidentes.
- **Las etiquetas deciden qué se ofrece, no qué se permite.** La API, Terraform y los flujos de trabajo pueden llevar un incidente a cualquier estado posterior. En la API, las etiquetas son el campo `onlyForLabels` del estado.

## El orden es una restricción real, no una preferencia de visualización

El orden se aplica cuando se escribe un cambio de estado, no solo cuando se dibuja la lista. Una misma regla rige cada cambio de estado de un incidente, una alerta, un episodio de incidentes o de alertas y un evento de mantenimiento, lo haga quien lo haga —el panel, Slack, Microsoft Teams, la API, Terraform, un flujo de trabajo o el propio OneUptime—, y tanto si se envía como una fila de la cronología de estados del registro como si se envía como una actualización de su estado actual:

- **Se rechazan las transiciones hacia atrás.** Pasar un incidente a un estado que está antes en el orden que su estado actual falla con un error que nombra ambos estados: «Incident cannot transition to Acknowledged state from Resolved state because Acknowledged is before Resolved in the order of incident states.» Un episodio está sujeto a la misma regla que los incidentes que agrupa, con su propio mensaje de error («Episode cannot transition to …»), así que un episodio resuelto no vuelve a un estado anterior, ni tampoco, a través de él, sus incidentes. Una actualización que haría retroceder un registro se rechaza antes de que se guarde nada.
- **Se rechaza volver a elegir el estado actual.** Poner un incidente en el estado en el que ya está falla con «Incident state cannot be same as previous state.»
- **Una fila con fecha anterior tiene que encajar entre sus vecinas.** Insertar una fila de cronología también se rechaza cuando la fila que la sigue tiene el mismo estado, o uno que está antes en el orden. Un estado que ya había terminado cuando lo añades forma parte solo del historial: ni a los propietarios ni a los suscriptores de la página de estado se les avisa de él, y el feed y los canales dicen que se añadió al historial y desde cuándo hasta cuándo duró.
- **Los botones de la cabecera siguen la posición de los estados marcados en el orden.** **Reconocer** y **Resolver** se ofrecen según dónde esté el estado actual en la lista ordenada. Un estado personalizado colocado *después* del estado resuelto nunca muestra un botón **Resolver**, porque un incidente en él ya cuenta como resuelto. El menú de estados de la cabecera y el formulario de cambio de estado de Slack y Microsoft Teams solo ofrecen los estados posteriores al actual; para un registro en el último estado de la lista, Slack y Teams dicen «There is no later state to move this incident to.» en lugar de abrir un formulario vacío.

Así que, cuando añadas un estado, colócalo donde de verdad pasaría un incidente por él. Ordenarlo mal no solo queda raro: hace imposibles algunas transiciones. Mover un estado más abajo cambia cómo cuentan los incidentes que ya están en él, en el momento en que lo sueltas.

Un episodio solo mueve sus incidentes adonde pueden ir. Cuando un episodio cambia de estado, cada uno de sus incidentes se mueve con él solo si el orden propio del incidente permite el cambio: un incidente que ya está en ese estado, o más allá —resuelto por su cuenta, o en un estado personalizado posterior al estado resuelto—, se queda donde está. El movimiento de cada incidente queda en su propia cronología y su feed. En Slack y Microsoft Teams, el cambio de estado del propio episodio dice cuántos de sus incidentes se movieron con él: un mensaje, no uno por incidente. Un incidente con un canal propio también recibe allí el aviso de su movimiento, como cuando se mueve por sí solo. Un canal en el que publican tus reglas de incidentes y que no se entera del episodio recibe una sola vez los incidentes que movió, en un mensaje que los nombra.

Un solo cambio vuelve a subir por la lista: la reapertura de una regla de agrupación. Una regla configurada para reabrir episodios resueltos recientemente reabre un episodio resuelto cuando un incidente que coincide llega dentro de su ventana, y devuelve el episodio a tu estado de creación. Es un cambio que hace el propio OneUptime —nada de lo que envíes puede pedirlo— y no reabre los incidentes del episodio.

Para corregir un estado puesto por error, elimina su fila en la página de la cronología de estados del registro (consulta [La cronología de estados](#la-cronología-de-estados)). El registro vuelve al estado de su última fila restante; un episodio cuya fila de resolución elimines vuelve a estar abierto, y se borra su hora de resolución. Si entonces el registro ya no está reconocido, los avisos continúan donde se detuvieron: cada política de guardia avisa a su siguiente nivel, y las personas cuyas reglas todavía tienen algo que enviar lo reciben.

Por la API y Terraform, el orden es la columna `order`: los números más bajos van primero. Un estado creado sin él va justo por encima del estado resuelto. Un número que escribe se conserva tal como se escribió y no mueve ningún otro estado, así que un estado gestionado con Terraform relee el número que se le dio; de dos estados con el mismo número, se muestra primero el más antiguo. Los estados integrados siguen conservando su orden: una escritura que pondría a dos de ellos en el mismo número, o fuera de orden, se rechaza.

## Las gravedades iniciales

Con el proyecto se crean tres gravedades, en este orden, de la más grave a la menos:

| Gravedad              | `order` | Color     | Descripción inicial                                                                                                                                                                       |
| --------------------- | ------- | --------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Incidente crítico** | `1`     | `#b70400` | Issues causing very high impact to customers. Immediate response is required. Examples include a full outage, or a data breach.                                                          |
| **Incidente mayor**    | `2`     | `#fd625e` | Issues causing significant impact. Immediate response is usually required. We might have some workarounds that mitigate the impact on customers. Examples include an important sub-system failing. |
| **Incidente menor**    | `3`     | `#ffbf53` | Issues with low impact, which can usually be handled within working hours. Most customers are unlikely to notice any problems. Examples include a slight drop in application performance. |

La gravedad es obligatoria cuando declaras un incidente, y es obligatoria en cada especificación de incidente de los criterios de un monitor, así que todo incidente —manual o automático— llega con una. Consulta [Declarar un incidente](/docs/incidents/declaring-incidents) para el flujo de declaración y [Plantillas de incidentes y alertas](/docs/monitor/incident-alert-templating) para el camino impulsado por monitores.

## Editar gravedades

Ve a **Incidentes → Ajustes → Estados y gravedades → Gravedad del incidente**. La misma forma que la página de estados: una fila por gravedad, de la más grave a la menos, arrastra una fila para cambiar su rango, **Crear Gravedad del incidente** añade una al final (la menos grave), con **Nombre**, **Descripción** y **Color** en el formulario, y el color ya elegido como en el formulario de estados.

El rango importa allí donde OneUptime compara gravedades: un episodio toma la gravedad de su incidente más grave, y los valores Critical y Warning de una recomendación de monitor corresponden a tu primera y tu segunda gravedad.

Dos diferencias con los estados:

- **Ninguna está integrada.** Cualquier gravedad se puede eliminar, incluidas las tres iniciales, cuando ya no la tiene ningún incidente ni ningún episodio: consulta [Archivar un estado o una gravedad](#archivar-un-estado-o-una-gravedad).
- **No hay indicadores que heredar, ni «Cuenta como».** Una gravedad nueva se comporta exactamente igual que las iniciales: es una etiqueta con un color y un rango.

Donde la gravedad hace algo más que describir: en **Incidentes → Reglas → Reglas de guardia**, el campo **Gravedades de incidente** de una regla es un criterio de coincidencia. Listar ahí **Incidente crítico** es como se expresa «avisar al equipo de base de datos por todo lo crítico»: la política de guardia vive en la regla, no en la gravedad.

**Cambiar la gravedad de un incidente** —con **Editar** en la tarjeta **Detalles del incidente** del incidente, por la API o Terraform (`incidentSeverityId`), con un flujo de trabajo o con las herramientas de IA— hace las mismas cuatro cosas se envíe como se envíe: el feed del incidente recibe una entrada **Incident updated** que nombra la nueva gravedad, se recalculan los plazos y el estado del SLA del incidente, su regla de recordatorio se vuelve a emparejar y las métricas de incidentes cuentan un cambio de gravedad. Guardar la gravedad que el incidente ya tiene no hace nada de eso, así que editar solo el título de un incidente deja sus plazos de SLA, sus recordatorios y su recuento de cambios de gravedad como estaban. La gravedad de una alerta funciona igual para su entrada de feed y sus recordatorios.

## Archivar un estado o una gravedad

Archive un estado o una gravedad que su equipo ya no deba usar, en lugar de eliminarlo. Archivar no cambia ningún incidente. Eliminar un estado quita sus filas del historial de cada incidente, y una gravedad no se puede eliminar mientras haya incidentes que la tengan.

- **Archivar** está en el menú **⋯** de la fila. Primero pide confirmación y enumera las reglas, plantillas, mediciones, criterios de monitor y flujos de trabajo configurados para usar el valor: lo siguen usando hasta que los cambie.
- **Las reglas de guardia de cada persona se mantienen.** Para una gravedad, el diálogo también dice cuántas personas tienen reglas de guardia para ella. Esas reglas se quedan como están, así que los incidentes que la tienen siguen avisando a esas personas. En la página **Cómo contactarme** de cada persona, la gravedad archivada aparece al final, marcada como **Archivado**: sus reglas se pueden cambiar o eliminar, pero no se pueden añadir nuevas.
- **Nadie puede volver a elegirlo.** El formulario de declaración, **Cambiar estado**, la cabecera del incidente, Slack, Microsoft Teams, las reglas, las plantillas y los criterios de monitor lo omiten. La API, Terraform y MCP lo rechazan, indicando el valor y dónde desarchivarlo.
- **Los incidentes lo conservan.** Un incidente que lo tiene lo conserva en cada edición posterior, su cronología de estados lo sigue mostrando y puede seguir filtrando por él.
- **Los valores archivados se listan aparte**, en la sección plegada **Estados de incidente archivados** o **Gravedades de incidente archivadas** bajo la tabla, con quién archivó cada uno y cuándo. **Desarchivar** devuelve uno tal como estaba.
- **Algunos no se pueden archivar.** Los estados creado, reconocido y resuelto, y la última gravedad sin archivar del proyecto. Su **Archivar** está bloqueado, con el motivo.

**Eliminar** dice primero lo que haría. Mientras haya incidentes o episodios con el valor, la eliminación se rechaza y el diálogo los enumera. En caso contrario, enumera lo que cambiaría la eliminación y ofrece **Archivar en su lugar**. Para eliminar varias a la vez, selecciónelas y elija **Eliminar** en **Acciones masivas**: el diálogo dice primero lo mismo de todas, las que no se pueden eliminar se quedan como están y el resto se elimina.

## Mover un incidente por sus estados

Un incidente cambia de estado de cinco formas:

| Forma                       | Dónde                                                                                       | Qué pide                                                                                                                                                                                                     |
| --------------------------- | ------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Botones de la cabecera**  | La cabecera del incidente: **Reconocer**, **Marcar como `<state name>`** y **Resolver**, y **Cambiar el estado a** en la flecha del botón principal | Una breve confirmación —**Reconocer incidente** o **Resolver incidente**— con **Notificar a suscriptores de la página de estado** y, plegada en **Añadir una nota pública**, la **Nota pública** opcional y su selector **Seleccionar plantilla de nota** (cuando el proyecto tiene plantillas de notas). Al resolver, también se pliega una causa raíz opcional en **Añadir la causa raíz**. |
| **Cronología de estados**   | **Cronología de estados** en el menú lateral del incidente                                  | Una fila añadida a mano, con **Estado del incidente**, **Comienza en** y **Notificar a suscriptores de la página de estado**.                                                                                |
| **Fila de la lista** | El menú **⋯** de la fila de un incidente en la lista de incidentes: **Reconocer**, **Resolver** y **Cambiar estado** | La confirmación de la cabecera, con el nombre del incidente. Un incidente que otro cambio ya movió se deja como está, y el diálogo dice por qué. No pide la causa raíz. |
| **Cambio masivo**           | **Reconocer**, **Resolver** o **Cambiar estado** sobre una selección en la lista de incidentes                            | Una página con el estado, **Notificar a suscriptores de la página de estado** y el mismo **Añadir una nota pública** plegado.                                                                               |
| **Automáticamente**         | Un criterio de monitor, o tu propio código                                                  | Un criterio con **Resolver incidente automáticamente** activado resuelve su incidente cuando el criterio deja de cumplirse. La API cambia el estado creando una fila en `/api/incident-state-timeline`.      |

Si el estado actual está antes del estado reconocido, la cabecera ofrece **Reconocer** y **Resolver**. Después, el botón principal es el siguiente estado de tu orden, con **Resolver** al lado, o solo **Resolver** cuando ningún otro estado va antes. Reconocer también detiene cualquier escalado de guardia del incidente. Quien, por su rol, no puede cambiar el estado del incidente ve los botones bloqueados y ningún menú de otros estados: al señalar uno, se nombran los permisos que se lo permitirían.

Cada una de estas formas escribe una fila de cronología. Un cambio de estado también hace algunas cosas que no tienes que pedir: publica una entrada en el feed del incidente, asigna un Comandante de incidente si el incidente aún no lo tiene, y actualiza el reloj del SLA. Reabrir un incidente resuelto inicia un registro de SLA nuevo desde la hora de reapertura.

## Qué hace reconocer

Un incidente queda reconocido desde el momento en que pasa a tu estado reconocido, a cualquier estado posterior —un estado **Mitigated** o **Investigating** que colocaste por debajo de **Reconocido**— o a un estado resuelto, sea cual sea de las cinco formas anteriores la que lo mueve. La columna **Cuenta como** de la página de ajustes de estados muestra cuáles son esos estados. Una vez reconocido:

- **Ya no se ofrece Reconocer.** Ni en la cabecera del incidente, ni en la aplicación móvil (su botón y su deslizamiento), ni en Slack o Microsoft Teams, ni mediante `acknowledge_incident` del servidor MCP de OneUptime. Reconocerlo de todos modos —desde un aviso de guardia, Slack o Teams— no lo devuelve hacia arriba en su lista: la respuesta dice quién llegó primero y cuándo, como «Incident INC-2 was already acknowledged by Simon Lee at 6:07 PM.»
- **La guardia deja de avisar por él.** Un respondedor que reconoce su aviso después de que un compañero reconociera el incidente, o lo hiciera avanzar, ve su aviso reconocido y el incidente se queda donde está.
- **El SLA se marca como respondido**, en el primer movimiento de ese tipo; avanzar luego por estados posteriores conserva esa hora.
- **El tiempo hasta el reconocimiento corre hasta ese primer movimiento**: el indicador de la **Vista general** del incidente, la métrica **Time to Acknowledge**, una medición que termina cuando **Se reconoce el incidente**, y el MTTA de los resúmenes de Slack y Microsoft Teams. Un incidente que pasó directamente de **Identificado** a **Investigating** quedó reconocido entonces; uno resuelto de inmediato quedó reconocido al resolverse.
- **Un filtro Reconocido** —en el widget de lista de incidentes de un panel, por ejemplo— muestra los incidentes en tu estado reconocido y en cualquier estado posterior, antes de resolverse.
- **La lista de incidentes dice quién lo reconoció**, en su columna **Reconocido por** o, donde la lista no tiene sitio para ella, bajo el estado del incidente: quien hizo ese primer movimiento, desde el panel, la aplicación móvil, un aviso, Slack o Microsoft Teams. Una clave de API, un flujo de trabajo o el propio OneUptime aparecen como tales. Un incidente resuelto antes de que nadie lo reconociera nombra a la persona que lo resolvió, o a nadie si no fue una persona, y uno que vuelve a estar abierto no nombra a nadie. El filtro **Reconocido por**, encima de la lista, encuentra los incidentes que reconoció una persona.

Las alertas y los episodios siguen la misma regla, con tus estados de alerta.

## Qué hace resolver

Un incidente se resuelve cuando pasa de un estado por encima de tu estado resuelto al estado resuelto, o a cualquier estado posterior, sea cual sea de las cinco formas anteriores la que lo mueve. Cada resolución:

- **Devuelve los monitores que retiene el incidente.** Un incidente declarado abierto retiene sus monitores: los puso en su estado de **Cambiar el estado del monitor a**, cuando nombra uno, y, declarado a mano con **Pausar el monitoreo** marcada, pausó su monitoreo, salvo en los monitores configurados para mantener el monitoreo durante los incidentes. Una edición mientras está abierto —añadir monitores, o cambiar ese estado— también hace que los retenga. Resolver reanuda su monitoreo y los devuelve a operativos, salvo que otro incidente abierto siga sobre ellos, y desde entonces el incidente no retiene nada. Un monitor que otro incidente abierto declarado a mano todavía pausa sigue en pausa; uno reabierto desde su resolución no retiene nada, así que no mantiene nada en pausa. Así que un incidente declarado ya resuelto no devuelve nada, y tampoco una segunda resolución tras una reapertura: un estado que sus monitores recibieran entretanto —de sus sondas, de un mantenimiento o puesto a mano— se mantiene. Consulta [Monitoreo mientras un incidente está abierto](/docs/incidents/declaring-incidents#monitoreo-mientras-un-incidente-está-abierto).
- **Marca el SLA como resuelto** y, cuando los borradores de post mortem de OneUptime AI están activados, redacta un post mortem.

Pasar de **Resuelto** a un estado posterior —**Closed**, por ejemplo— no es una segunda resolución: nada de esto vuelve a ejecutarse, y no empieza ningún SLA nuevo. Un incidente declarado antes de que OneUptime empezara a registrar esto devuelve sus monitores en su próxima resolución, como antes.

## Escribir la causa raíz al resolver

Al resolver el incidente desde su cabecera, con **Resolver** o con **Cambiar el estado a** un estado resuelto, la confirmación pliega una **Causa raíz** opcional en **Añadir la causa raíz**: por qué ocurrió. Lo que escribas ahí pasa a ser la causa raíz del incidente, como si lo hubieras escrito en su página **Causa raíz**, y la investigación del incidente que hace OneUptime AI se califica según ella (consulta [Cómo le va a OneUptime AI](/docs/ai/ai-sre#cómo-le-va-a-oneuptime-ai)). Si lo dejas vacío, el incidente se resuelve como antes y conserva la causa raíz que tiene.

Escribirla requiere permiso para editar el incidente, aparte del permiso para cambiar su estado: a quien no lo tiene no se le ofrece **Añadir la causa raíz**, y un cambio de estado que envíe con una causa raíz se rechaza entero, así que el incidente conserva su estado. Por la API, envíala con la fila que creas en `/api/incident-state-timeline`, como `writtenRootCause` en `miscDataProps`.

## La cronología de estados

La página **Cronología de estados** del menú lateral del incidente es el registro de auditoría de cada estado por el que ha pasado el incidente. La tarjeta de esa página dibuja toda la vida del incidente como una cronología:

- **La banda** muestra cada estado como un tramo de su color, tan largo como el incidente estuvo en él, para que la evolución del incidente se lea de un vistazo. Mientras el incidente está abierto, la banda llega hasta **Ahora**; una vez resuelto, termina poco después de su último cambio. Señala un tramo para ver cuándo empezó y cuánto duró, y haz clic en él para encontrar su cambio en la lista. Los cambios demasiado juntos para distinguirlos se dibujan como un solo tramo rayado: haz clic en él, o arrastra sobre la banda, para acercar, y **Restablecer zoom** vuelve atrás.
- **Encima de la banda**, cada estado aparece con el tiempo que el incidente pasó en él.
- **Debajo de la banda**, cada cambio aparece del más reciente al más antiguo, agrupado por día y en tu zona horaria: cuándo empezó y terminó, cuánto duró, quién lo hizo y, debajo, **Suscriptores de la página de estado:** si la notificación de la página de estado de ese cambio se envió, se omitió o sigue pendiente, con un enlace **más detalles** y, cuando el envío falló, una acción **Reintentar**. **Reintentar** envía el cambio de estado solo a los suscriptores que aún no lo recibieron, salvo que pidas enviarlo de nuevo a todos los suscriptores.

Cada cambio tiene dos acciones:

- **Ver causa** — abre un diálogo **Causa raíz** que muestra el Markdown registrado con ese cambio de estado.
- **Ver registros** — abre un diálogo que explica por qué cambió el estado, con un visor **Registro de estados del incidente**. Cuando el cambio tiene más de 90 días, el visor muestra solo el resumen de la comprobación que hay detrás, salvo que un servidor autoalojado conserve las comprobaciones completas más tiempo: consulte [Retención de datos](/docs/telemetry/data-retention).

**Cronología** y **Tabla**, en la cabecera de la tarjeta, cambian entre la cronología y la tabla que era antes la página: una fila por cambio con **Comienza en**, **Termina en** y **Duración**, filtros, vistas guardadas y acciones masivas. Tu elección se guarda en tu navegador, para todas las cronologías de estado. Las alertas, los episodios y los eventos de mantenimiento dibujan sus cronologías de estados de la misma forma. La **Cronología de estados** de un monitor y de un sitio de red se abre en cambio en el último mes, elegido como cualquier otro intervalo de tiempo, con el periodo anterior y el siguiente a un clic.

En el panel, las filas de la cronología se pueden añadir y eliminar, pero no editar; un incidente siempre conserva al menos una fila. Por la API se puede corregir el `startsAt` de una fila, y cada medición calculada a partir de la cronología lo sigue. La fila anterior termina entonces a la nueva hora, que debe quedar entre los comienzos de las filas anterior y siguiente. También se puede corregir el estado de una fila, por uno que encaje entre los de las filas anterior y siguiente. La última fila conserva su estado, porque el incidente está en él: elimina esa fila en su lugar.

> [!WARNING]
> Eliminar la fila equivocada reescribe la historia del incidente, así que trátalo como una herramienta de corrección y no como un hábito de limpieza.

## La lista de incidentes activos

**Incidentes → Incidentes activos** es la lista que vigilas durante un turno. Su definición es exactamente una condición: el estado actual del incidente está por encima de tu estado resuelto, el primer estado del orden marcado con `isResolvedState`. No se tiene en cuenta nada más: ni la gravedad, ni la antigüedad, ni si alguien lo ha reconocido.

El elemento del menú lateral lleva una insignia roja con un contador que usa la misma consulta, así que la insignia y la lista siempre coinciden. Cuando no hay nada que ver, la página lo dice.

La consecuencia práctica: un estado personalizado que añadas por encima del estado resuelto mantiene los incidentes en esta lista —«Mitigated» no es «terminado»—, y uno que coloques después los saca de ella, como hace el estado resuelto. Las alertas y los episodios siguen la misma regla con sus propios estados, y los contadores del menú lateral, los recordatorios, las páginas de estado y la aplicación móvil la leen todos.

**Todos los proyectos**, en la parte superior de esta lista cuando perteneces a más de un proyecto, la abre para todos los proyectos a los que perteneces a la vez, con el proyecto de cada incidente al lado. La campana de notificaciones y **Incidentes activos** en la paleta de comandos también la abren. Los incidentes de cada proyecto siguen sus propios estados, cada incidente se abre en su propio proyecto y ves lo que podrías ver en ese proyecto: nada de un proyecto donde tu rol no puede leer incidentes, o que exige el inicio de sesión único hasta que inicies sesión con él, y un incidente privado solo si es tuyo o de uno de tus equipos. **No reconocido** reduce la lista a los incidentes que siguen en el estado de creación de su proyecto. **Esperándote** y **Esperando a otros** los separan según quién debe ocuparse de ellos, como hace la campana: consulta [Qué cuenta la campana](/docs/introduction/home#qué-cuenta-la-campana).

## Avisar a los suscriptores de la página de estado de un cambio de estado

Un cambio de estado puede notificar a los suscriptores de tu página de estado, pero pasa por varias barreras. Entenderlas ahorra mucha depuración del tipo «¿por qué no se notificó a nadie?».

```mermaid title="¿Llega un cambio de estado a los suscriptores?"
flowchart TB
    change["Cambio de<br/>estado guardado"] --> box{"¿Casilla Notificar<br/>activada?"}
    box -->|No| skipped["Omitido"]
    box -->|Sí| note{"¿Con una nota pública?"}
    note -->|Sí| carried["La nota es el mensaje"]
    note -->|No| queued["Fila en cola"]
    queued --> gates{"¿Supera cada barrera?"}
    gates -->|No| reason["Omitido, motivo<br/>registrado"]
    gates -->|Sí| sent["Suscriptores<br/>notificados"]
```

La notificación se solicita por fila de cronología con **Notificar a suscriptores de la página de estado** (`shouldStatusPageSubscribersBeNotified`), la casilla del diálogo de cambio de estado y del formulario manual de la cronología. En el diálogo de cambio de estado empieza desactivada cuando el incidente se declaró sin notificar a los suscriptores. La misma casilla decide también si la nota pública del diálogo notifica a alguien. Cuando está desactivada, la fila se guarda con un estado omitido y una explicación. Cuando está activada, la fila se pone en cola y una tarea en segundo plano la recoge: la tarea se ejecuta cada minuto, así que la entrega es rápida pero no instantánea.

**La fila en cola se omite después cuando se cumple cualquiera de estas condiciones:**

- **El nuevo estado es el estado de creación.** A los suscriptores ya se les avisó cuando se declaró el incidente, así que la primera fila de la cronología no envía a propósito un segundo mensaje.
- **El estado ya había terminado cuando se añadió.** Una fila con fecha anterior a la que sigue otra posterior solo corrige el historial: el incidente está en otro estado.
- **El incidente no tiene monitores adjuntos.** Sin recursos, no hay ninguna página de estado en la que situar el incidente.
- **El incidente no es visible en la página de estado** (`isVisibleOnStatusPage` está desactivado).
- **La página de estado tiene los incidentes desactivados** (`showIncidentsOnStatusPage` está desactivado). Esta es por página de estado: otras páginas que muestran el mismo monitor siguen recibiendo la notificación.
- **La página de estado está fuera del alcance del incidente.** Un incidente limitado a algunas páginas de estado con **Limitar a estas páginas de estado** solo notifica a esas páginas entre las que listan sus monitores, y una página con **Mostrar solo incidentes limitados a esta página** activado nunca recibe notificación de un incidente que no esté limitado a ella. También esta es por página de estado. Consulta [Una página de estado por audiencia](/docs/status-pages/one-status-page-per-audience).

**Una cosa más que cambia el resultado.** Si escribes una **Nota pública** en el diálogo de cambio de estado (en **Añadir una nota pública**) o en la acción masiva **Cambiar estado** mientras **Notificar a suscriptores de la página de estado** está activado, la fila de la cronología se marca como ya notificada en lugar de ponerse en cola, y su mensaje de estado dice que la nota la llevó. Es la propia nota la que llega a los suscriptores, así que reciben un mensaje en lugar de dos. Una nota que solo contiene espacios no se publica, y la fila se pone en cola como siempre. Los cambios de estado de los mantenimientos programados funcionan igual. El tipo de evento detrás del mensaje simple de cambio de estado es `Subscriber Incident State Changed`.

**La nota dice en qué estado está ahora el incidente.** Como la nota es el único mensaje, nombra el nuevo estado en cada canal, como lo habría hecho el mensaje de cambio de estado: el asunto del correo es `[Resolved Incident] <title>` y sus detalles muestran una fila **Estado** en el color del estado, el SMS dice `Incident <title> on <status page> is Resolved.`, los mensajes de Slack y Microsoft Teams llevan una línea `**Status:** Resolved`, y la carga útil `IncidentNoteCreated` del webhook lleva `incidentState` en `data`. Una nota publicada por sí sola conserva su mensaje habitual, igual que la notificación de actualización de una edición.

**Publicar la nota necesita su propio permiso.** Cambiar el estado y publicar una nota pública son permisos distintos (**Create Incident State Timeline** y **Create Incident Status Page Note** en un rol personalizado; los roles predefinidos de incidente y de proyecto tienen ambos). Cambiar el estado no requiere permiso para editar el incidente: consulta [Cambiar un estado](/docs/permissions/index#cambiar-un-estado). A quien puede cambiar el estado de un incidente pero no publicar notas públicas no se le ofrece **Añadir una nota pública** en el diálogo ni en la acción masiva **Cambiar estado**. Un cambio de estado que envíe con una nota por la API se rechaza entero, con un mensaje que dice que el estado no se cambió y por qué, para que nunca se registre un cambio como comunicado por una nota que nunca se publicó. Sin la nota, el cambio se aplica. Las alertas, los episodios de alerta y los episodios de incidente ofrecen en su lugar una nota privada con un cambio de estado (**Añadir una nota privada**), y funciona igual: publicarla requiere el permiso propio de la nota (**Create Alert Internal Note**, **Create Alert Episode Internal Note** o **Create Incident Episode Internal Note** en un rol personalizado; los roles predefinidos de alerta, de incidente y de proyecto los tienen), y un cambio de estado enviado con una nota privada por alguien sin ese permiso se rechaza entero, así que el estado no cambia.

**El cambio de estado de un incidente privado lleva una nota privada.** Un incidente privado no admite notas públicas, así que su diálogo de cambio de estado pliega **Añadir una nota privada** en lugar de **Añadir una nota pública**, no pregunta por los suscriptores y ofrece la nota a quien pueda publicar una nota privada en él. La acción masiva **Cambiar estado** añade su nota como nota privada a cada incidente privado que mueve y no avisa a nadie de ellos. Un cambio de estado enviado a través de la API con una nota pública en un incidente privado se rechaza entero: «The state was not changed: it comes with a public note, and this incident is private, so public notes cannot be added to it. Post the note as a private note, or leave it out.»

**Enviado significa enviado a cada suscriptor.** La tarea espera cada mensaje y lo cuenta como enviado o fallido, por página de estado y canal, y el mensaje de estado de la fila lista esos recuentos. Un solo mensaje fallido, o un envío que se quedó sin tiempo o se interrumpió, deja la fila como **Fallido**. Consulta [Suscriptores y anuncios](/docs/status-pages/subscribers#comprobar-lo-que-se-envió).

Para saber quién recibe estos mensajes y cómo se eligen las plantillas, consulta [Suscriptores y anuncios](/docs/status-pages/subscribers).

## Mantener un incidente fuera de la página de estado

Cuatro cosas distintas deciden si un incidente aparece siquiera en una página pública, y las cuatro deben cumplirse:

- **Mostrar incidentes** (`showIncidentsOnStatusPage`) en la propia página de estado.
- **Visible en la página de estado** (`isVisibleOnStatusPage`) en el incidente: un interruptor de la página **Ajustes** del incidente. Vale true por defecto y no está en el asistente de declaración; un criterio de monitor puede definirlo con **Mostrar incidente en la página de estado**. Un incidente declarado oculto no avisa a ningún suscriptor al crearse; cuando activas este interruptor más tarde, el formulario de edición ofrece **Notificar a los suscriptores que se creó este incidente**. Consulta [Declarar un incidente](/docs/incidents/declaring-incidents).
- **La página está al alcance del incidente.** La página lista uno de los monitores del incidente y, si el incidente está limitado a algunas páginas de estado, es una de ellas. Una página con **Mostrar solo incidentes limitados a esta página** activado solo muestra los incidentes limitados a ella. Consulta [Una página de estado por audiencia](/docs/status-pages/one-status-page-per-audience).
- **El estado actual está por encima del estado resuelto.** Esto es lo que retira un incidente de la sección activa: la consulta de la página de estado obtiene los incidentes cuyo estado actual está por encima de tu estado resuelto, así que el estado resuelto y cualquier estado posterior retiran el incidente. No archivas ni cierras nada: lo resuelves, y pasa al historial.

**Los incidentes privados nunca aparecen.** Activar **Incidente privado** oculta el incidente en todas las páginas de estado, independientemente de los interruptores anteriores, y lo restringe a sus propietarios más los Administradores del proyecto y Propietarios del proyecto. Nada de él llega tampoco a un suscriptor de la página de estado: ni su creación, ni sus cambios de estado, ni sus notas públicas, ni su post mortem. Las imágenes de su descripción, su post mortem, sus campos personalizados y sus notas públicas no son visibles para todo el mundo mientras es privado. Tampoco admite notas públicas: consulta [Los incidentes privados solo admiten notas privadas](/docs/incidents/notes-owners-and-feed#los-incidentes-privados-solo-admiten-notas-privadas).

Los dos interruptores se mantienen sincronizados, así que la página **Ajustes** del incidente siempre muestra lo que hacen las páginas de estado:

- Hacer privado un incidente desactiva con él **Visible en la página de estado**.
- Activar **Visible en la página de estado** mientras el incidente sigue siendo privado lo deja desactivado. Para publicar un incidente privado, desactiva **Incidente privado** y activa **Visible en la página de estado**, en un solo guardado o uno tras otro.

Esto se cumple escriba quien escriba el incidente: el panel, la API, Terraform, un flujo de trabajo, un monitor, una plantilla de incidente o una regla de privacidad. Un valor enviado como texto, como `"true"`, cuenta igual que `true`. Una escritura sobre muchos incidentes que activa **Visible en la página de estado** —el **Update Many** de un flujo de trabajo, por ejemplo— muestra los que no son privados y deja ocultos todos los privados. Cada incidente se decide tal como está cuando le llega la escritura, así que un cambio de su privacidad que llegue en el mismo momento nunca queda pisado: un incidente nunca se guarda privado y visible a la vez. Un incidente creado privado se crea oculto, y no avisa a ningún suscriptor de su creación.

**Los episodios siguen la misma regla.** Un episodio de incidente privado se oculta en todas las páginas de estado, diga lo que diga su interruptor **Visible en la página de estado**, y sus suscriptores no se enteran de nada sobre él. En la página **Ajustes** del episodio, el interruptor lo dice, y se queda desactivado mientras el episodio es privado. Un incidente privado nunca lleva su episodio a una página de estado: un episodio solo llega a una página a través de incidentes que no son privados.

:::details Actualizar desde una versión sin estas reglas
Los incidentes y episodios guardados como privados con **Visible en la página de estado** aún activado, de antes de estas reglas, lo tienen desactivado al actualizar. No se envía nada a nadie. Las imágenes que un incidente o episodio así había hecho visibles para todo el mundo vuelven a ser privadas, salvo que algo que muestran tus páginas de estado las siga conteniendo. Lo mismo ocurre con las imágenes de las notas públicas de incidentes, episodios y eventos de mantenimiento que tus páginas de estado no muestran, que antes seguían siendo visibles para todo el mundo.
:::

Cuánto historial resuelto conserva la página es un ajuste de la página de estado, no del incidente. Consulta [Recursos y grupos de la página de estado](/docs/status-pages/resources-and-groups) para ver cómo los monitores de la página deciden qué incidentes aparecen.

## Próximos pasos

:::cards
- [Declarar un incidente](/docs/incidents/declaring-incidents): Elige un estado inicial y una gravedad al declarar.
- [Notas, responsables y actividad de incidentes](/docs/incidents/notes-owners-and-feed): Publica la nota pública que acompaña a un cambio de estado.
- [Configuración y automatización de incidentes](/docs/incidents/settings): Mide el tiempo entre estados, y usa las gravedades en las reglas.
- [Suscriptores y anuncios](/docs/status-pages/subscribers): Quién recibe los mensajes que envía un cambio de estado.
:::
