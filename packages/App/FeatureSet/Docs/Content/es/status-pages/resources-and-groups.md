# Recursos y grupos de la página de estado

Un recurso es una fila de tu página de estado: un monitor o un grupo de monitores, con un nombre que tus clientes entienden, su estado actual y, si quieres, su tiempo de actividad y su historial. Los grupos son secciones que contienen recursos, de modo que una página con cuarenta monitores se lee como «API», «Aplicación web» y «Canalización de datos» en lugar de como una lista interminable. Construyes ambos en una sola pantalla: abre una página de estado y elige **Recursos** en su menú lateral.

> [!TIP]
> ¿Eres nuevo? Sigue primero la guía: [Publicar una página de estado](/docs/guides/status-page).

:::cards
- [Añadir un monitor](#añadir-un-monitor): Pon un monitor en la página, con el nombre que leen los visitantes.
- [Grupos](#grupos): Divide la página en secciones y anídalas.
- [Reglas de monitores](#añadir-monitores-automáticamente-con-reglas-de-monitores): Deja que una regla añada por ti cada monitor que coincida.
- [Reglas de grupos de monitores](#añadir-grupos-de-monitores-automáticamente-con-reglas-de-grupos-de-monitores): Deja que una regla añada por ti cada grupo de monitores que coincida.
- [Importar grupos desde CSV](#importar-grupos-desde-csv): Construye una jerarquía profunda de una vez.
:::

Los visitantes juzgan «¿es cosa mía o de ellos?» a partir de estas filas, así que nómbralas como tus clientes hablan de tu producto: **Checkout API**, no `prod-checkout-lb-healthcheck-us-east-1`.

## Cómo sube un estado por la página

Cada fila muestra el estado actual de su monitor. Cada nivel por encima muestra el peor estado de todo lo que hay debajo, siendo el peor estado el de mayor prioridad entre los estados de monitor de tu proyecto.

```mermaid title="Cómo llega el estado de un monitor a lo alto de la página"
flowchart TB
    subgraph Rows["Filas de recursos"]
        direction LR
        M["Monitor:<br/>su propio estado"]
        MG["Grupo de monitores:<br/>el peor de sus monitores"]
    end
    Rows --> G["Encabezado del grupo:<br/>peor estado por debajo"]
    G --> P["Grupo padre:<br/>peor estado por debajo"]
    Rows --> O["Banner del estado general:<br/>peor estado de la página"]
```

Un recurso decide más que el color de su fila:

- **Los monitores archivados no se muestran.** Un monitor archivado ya no se comprueba, así que su último estado queda congelado; la página omite su fila (y lo deja fuera del estado de un grupo de monitores) en lugar de mostrar ese estado congelado como si fuera actual. La fila se conserva, así que desarchivar el monitor la recupera al instante.
- **Un monitor con el monitoreo desactivado muestra No monitoreado.** Nada lo comprueba, así que el último estado que tuvo no dice nada ahora: su fila muestra **No monitoreado** en gris y no cuenta ni para el grupo que la contiene ni para el banner del estado general. Sus barras de historial conservan su historial hasta que se desactivó su monitoreo y dejan fuera el tiempo posterior: un día con el monitoreo desactivado indica **No monitoreado**, no falta de datos, y un día en que lo estuvo en parte dice durante cuánto tiempo. Un grupo de monitores cuenta solo sus monitores con el monitoreo activado, y muestra **No monitoreado** cuando está desactivado para todos ellos; sus barras y su tiempo de actividad dejan fuera, de cada monitor, el tiempo con el monitoreo desactivado, y un día en que estuvo desactivado para todos indica también **No monitoreado**. Cuando no se monitorea nada de la página, el banner lo dice. Las barras y la disponibilidad excluyen del mismo modo el tiempo en que un incidente declarado a mano o un evento de mantenimiento pausó un monitor sin ponerlo en un estado: su estado era solo lo que vio su última comprobación, y un día que una pausa así dejó fuera indica **Pausado por un incidente** o **Pausado por mantenimiento programado**, no **No monitoreado**. Una pausa de un incidente o de un evento que puso el monitor en un estado cuenta como ese estado. Consulta [Monitoreo mientras un incidente está abierto](/docs/incidents/declaring-incidents#monitoreo-mientras-un-incidente-está-abierto) y [Qué afecta un evento](/docs/scheduled-maintenance/index#qué-afecta-un-evento).
- **Un monitor que nada ha comprobado todavía muestra Aún no monitoreado.** Todo monitor empieza en un estado operativo, así que hasta que vuelve su primera comprobación, su fila muestra **Aún no monitoreado** en gris en lugar de ese estado, y no cuenta ni para el grupo que la contiene ni para el banner del estado general. Un grupo de monitores deja fuera de su estado los monitores que nada ha comprobado todavía, y muestra **Aún no monitoreado** cuando no se ha comprobado ninguno de ellos. Sus barras de historial y su tiempo de actividad empiezan también en la primera comprobación: un día anterior indica falta de datos, no un día en funcionamiento, y un recurso que nada ha comprobado todavía muestra un guion como tiempo de actividad y queda fuera del tiempo de actividad del grupo que lo contiene y del porcentaje de tiempo de actividad general. Un estado que un incidente o una persona fijó antes de la primera comprobación se muestra, y cuenta en el tiempo de actividad, tal cual. Cuando todavía no se ha comprobado nada de la página, el banner lo dice.
- **Los recursos deciden qué incidentes muestra la página.** Un incidente aparece aquí, y los suscriptores de la página se enteran, cuando uno de los monitores del incidente es un recurso de la página, directamente o a través de un grupo de monitores. Pon el mismo monitor en varias páginas y sus incidentes llegan a todas, salvo que un incidente se limite a algunas de ellas. Consulta [Una página de estado por audiencia](/docs/status-pages/one-status-page-per-audience).
- **La fila de un grupo de monitores representa a cada monitor que contiene, también para los suscriptores.** En una página que permite a los suscriptores elegir recursos, quien se suscribe a un grupo de monitores se entera de los incidentes, los eventos de mantenimiento y los anuncios de cualquier monitor del grupo, como si hubiera elegido ese monitor. Consulta [Suscriptores y anuncios](/docs/status-pages/subscribers#dejar-que-los-suscriptores-elijan-recursos-y-tipos-de-eventos).

## La pantalla Recursos

La entrada se llama **Recursos** en los proyectos con los grupos de monitores activados, y **Monitores** en los demás; es la misma pantalla. Antes los grupos tenían su propia página, y la antigua dirección `/groups` abre ahora esta pantalla.

La pantalla está dividida en dos:

| Parte | Qué contiene |
| ---- | ------------- |
| **Navegador de grupos** (izquierda) | Todos los grupos de la página, en árbol, con un cuadro **Buscar grupos...** encima y un recuento debajo, como `3 groups · 12 resources`. Una lista larga termina con un botón **Mostrar N más de M**. |
| **Parte superior de la página** | La primera fila del navegador: los recursos sin grupo, que los visitantes ven primero, por encima de todos los grupos. En una página sin grupos, el panel derecho se titula en su lugar **Todos los recursos**. |
| **Panel de recursos** (derecha) | Los recursos del grupo seleccionado. Su cabecera contiene **Editar grupo**, el botón principal **Añadir monitor** y un menú **Más acciones**. |
| Cabecera de la tarjeta | **Nuevo grupo** y un menú de tres puntos con **Importar grupos desde CSV** y **Actualizar**. |

**Los estados vacíos te dicen qué hacer.** Un grupo vacío muestra **Aún no hay monitores aquí** con **Añadir monitor**, **Añadir varios** y, solo mientras la página no tenga ningún grupo, **Crear un grupo**. Una búsqueda sin resultados muestra **Ningún recurso coincide con tu búsqueda**.

## Añadir un monitor

:::steps
### Elegir dónde va la fila

En el navegador de grupos, selecciona el grupo al que pertenece el recurso, o **Parte superior de la página** para una fila sin grupo.

### Hacer clic en Añadir monitor

Se abre el cuadro de diálogo **Add a monitor to {group}**. Ocupa una sola página.

### Elegir el monitor

Elígelo en **Monitor** (texto de ejemplo **Seleccionar monitor**). **Nombre para mostrar**, el texto que leen los visitantes, se rellena con el nombre del monitor y lo sigue si eliges otro monitor, hasta que escribas un nombre propio. Se guarda aparte del nombre del monitor, así que cambiarlo aquí no cambia nada de la monitorización.

### Configurar las opciones de visualización, si quieres

**Más campos** está plegado. Contiene **Descripción** (Markdown opcional que se muestra bajo la fila, ideal para una frase que explique qué hace realmente el servicio; una imagen incluida se muestra a todos los visitantes) y las [opciones de visualización](#opciones-de-visualización-de-un-recurso). Si lo dejas cerrado, el recurso recibe sus valores predeterminados.

### Guardar el recurso

Haz clic en **Añadir monitor**. La fila aparece en el grupo y en la página de estado.
:::

En un grupo de cuadrícula, el cuadro de diálogo también pide la fila y la columna donde va el monitor, por encima de **Más campos**; consulta [Diseño de lista o de cuadrícula](#diseño-de-lista-o-de-cuadrícula).

> [!TIP]
> Para mostrar varias comprobaciones como una sola fila, añade un [grupo de monitores](/docs/monitor/monitor-groups). Con el interruptor **Grupos de monitores** activado (**Ajustes del proyecto** > **Básico** > **Productos**, que se guarda en cuanto lo cambias), un enlace bajo la lista desplegable dice **Añade un grupo de monitores en su lugar.** Haz clic en él y **Monitor** pasa a ser **Grupo de monitores** (**Seleccionar grupo de monitores**); **Añade un monitor en su lugar.** vuelve atrás.

**Editar recurso**, el lápiz de una fila, se abre en lo que muestra la fila: la fila de un grupo de monitores en **Grupo de monitores**, con el grupo elegido, y la de un monitor en **Monitor**. Con el interruptor **Grupos de monitores** activado, el enlace bajo la lista desplegable dice **Muestra un monitor en su lugar.** en la fila de un grupo y **Muestra un grupo de monitores en su lugar.** en la de un monitor. Cambia la lista desplegable solo en ese diálogo, y al guardar la fila pasa a mostrar lo que elegiste. **Nombre para mostrar** sigue la nueva elección mientras siga siendo el nombre de lo que mostraba la fila, y se queda como está si cambiaste el nombre de la fila. En la lista, la fila de un grupo cuyo nombre para mostrar es el del propio grupo dice **Igual que el nombre del grupo de monitores**.

### Añadir varios a la vez

**Añadir varios** (también **Añadir varios monitores** en el menú **Más acciones**) abre **Añadir varios monitores**. También ocupa una sola página: una selección múltiple **Monitores** y luego los mismos **Más campos** plegados, cuyas opciones de visualización se aplican a cada monitor que elijas. Cada recurso toma el nombre para mostrar y la descripción de su monitor, y **Añadir monitores** los añade todos. Es la forma más rápida de llenar una página nueva.

La selección múltiple tiene una pestaña **Etiquetas**: haz clic en una etiqueta y se seleccionan a la vez todos los monitores que la llevan.

Los grupos de monitores se añaden de la misma forma. Con el interruptor **Grupos de monitores** activado, **Más acciones** también tiene **Añadir varios grupos de monitores**, que abre **Añadir varios grupos de monitores**: una selección múltiple **Grupos de monitores** y luego los mismos **Más campos** plegados. Cada recurso toma el nombre para mostrar y la descripción de su grupo de monitores, y **Añadir grupos de monitores** los añade todos; un grupo de monitores que ya está en la página se deja como está y aparece en **Ya añadidos**. El enlace bajo la selección múltiple, **Añade grupos de monitores en su lugar.** o **Añade monitores en su lugar.**, cambia entre los dos diálogos y conserva las opciones de visualización que hayas elegido. En un grupo vacío, **Añadir varios** se abre con grupos de monitores cuando **Añadir monitor** se ha cambiado a ellos.

### Añadir dos veces por etiqueta es seguro

Una página de estado lista un monitor una sola vez. Añadir es idempotente, así que elegir de nuevo la misma etiqueta después de etiquetar unos cuantos monitores nuevos solo añade los nuevos: los monitores que ya estaban en la página se quedan exactamente como están, con el nombre para mostrar y las opciones que les diste.

El resumen al final de la adición masiva lo dice: los monitores añadidos aparecen en **Añadido**, y los que ya estaban en **Ya añadidos**. Nada se notifica como fallo y no se escribe nada para ellos.

La misma regla se aplica en cualquier otro lugar donde se crea un recurso. Añadir un monitor que ya está en la página desde el formulario de adición individual, o apuntar a él un recurso existente desde el formulario de edición, se rechaza con *«This monitor is already added to this status page»*, también cuando el recurso existente está en otro grupo, porque un visitante seguiría viendo el monitor dos veces. Para mostrar un monitor en otro grupo, elimina el recurso que ya tiene y añádelo donde lo quieras.

Un recurso muestra un monitor o un grupo de monitores, nunca los dos y nunca ninguno. Apuntar un recurso a uno vacía el otro, así que pasar una fila de un monitor a un grupo de monitores es un solo cambio. Desde la API, un recurso que nombra los dos se rechaza con *«A status page resource shows a monitor or a monitor group, not both. Send one of them.»*, y uno que no nombra ninguno, o un cambio que lo dejaría sin ninguno, con *«A status page resource needs a monitor or a monitor group to show»*.

## Opciones de visualización de un recurso

La sección **Más campos** es la misma en el formulario de adición individual y en el cuadro de diálogo masivo. Empieza plegada en ambos, y también en **Editar recurso**, donde su cabecera plegada muestra lo que no está en su valor predeterminado. Todo aquí es por recurso: dos filas del mismo grupo pueden configurarse de forma distinta.

| Campo | Predeterminado | Qué hace |
| ----- | ------- | ------------ |
| **Información sobre herramientas** (`displayTooltip`) | Vacío | Se muestra como información emergente junto al recurso en tu página de estado. Úsalo para el alcance: «Clientes de EE. UU. y de la UE». |
| **Mostrar estado actual del recurso** (`showCurrentStatus`) | Activado | Muestra el estado actual, como operativo, degradado o fuera de línea, junto a la fila. |
| **Mostrar % de tiempo de actividad** (`showUptimePercent`) | Desactivado | Muestra un porcentaje de tiempo de actividad junto al recurso. |
| **Seleccionar precisión de tiempo de actividad** (`uptimePercentPrecision`) | Un decimal | Aparece cuando **Mostrar % de tiempo de actividad** está activado, y entonces es obligatorio. |
| **Mostrar gráfico de historial de estado** (`showStatusHistoryChart`) | Activado | Muestra las barras diarias del historial de tiempo de actividad del recurso. |

**Nombre para mostrar** (`displayName`) y **Descripción** (`displayDescription`) también son solo de visualización: nunca cambian el propio monitor.

## Porcentajes de tiempo de actividad y gráficos de historial

**Mostrar % de tiempo de actividad** y **Mostrar gráfico de historial de estado** leen un mismo ajuste de toda la página: cuántos días abarcan. Es **Historial de tiempo de actividad** en la tarjeta **Lo que muestra tu página de estado** de **Páginas de estado → tu página → Avanzado → Ajustes**. Acepta de 1 a 90 días y su valor predeterminado es 90. Así que activa los interruptores recurso por recurso y define la ventana una sola vez para toda la página.

**La precisión es cuestión de criterio.** **Seleccionar precisión de tiempo de actividad** ofrece `99% (No Decimal)`, `99.9% (One Decimal)`, `99.99% (Two Decimal)` y `99.999% (Three Decimal)`. Más decimales parecen precisos e invitan a discutir el tercero; si publicas un SLA de tres nueves, ajústate a él y no más.

Los grupos tienen sus propias copias de estos interruptores (ver más abajo), así que un grupo puede mostrar un porcentaje acumulado mientras los monitores que contiene no muestran nada, o al revés.

Los colores de las barras del gráfico de historial se definen en **Más ajustes** de la página **Apariencia**, y qué estados de monitor cuentan como «caído», en **Cuenta como tiempo de inactividad**, en la tarjeta **Lo que muestra tu página de estado** de **Ajustes**; ambos se explican en [Marca y dominios de la página de estado](/docs/status-pages/branding-and-domains).

Cada barra es un día. Pasa el puntero sobre una barra o haz clic en ella (tócala en un teléfono, o pulsa Intro con el teclado) para leer el día: su tiempo de actividad, cuánto duró cada estado, los incidentes declarados ese día y el mantenimiento programado que hubo en él, cada uno con un enlace a su propia página. En una página que muestra episodios pero no incidentes, el día enumera en su lugar el episodio al que pertenece cada uno de sus incidentes, una sola vez, con un enlace a la página del episodio. Un día con mantenimiento programado lleva una franja azul en la parte superior de su barra y, mientras un evento está en curso, cada recurso de sus monitores muestra «En mantenimiento» junto a su nombre. El mantenimiento no cambia ni el color de una barra ni el tiempo de actividad, que salen de los estados del monitor. Un evento con un **Cambiar el estado del monitor a** cuenta su tiempo como ese estado: para que el trabajo planificado cuente como tiempo de actividad, dale un estado que no sea uno de los de **Cuenta como tiempo de inactividad** de la página. Un evento sin ninguno excluye su tiempo de las barras y del tiempo de actividad, como se excluye el tiempo con el monitoreo desactivado: nada comprobó el monitor, así que el estado en que quedó no dice nada del trabajo. Un día que ese tiempo ocupa por completo indica **Pausado por mantenimiento programado**, no **No monitoreado**. Consulta [Qué afecta un evento](/docs/scheduled-maintenance/index#qué-afecta-un-evento).

Cada barra es un día en la zona horaria del propio lector, la misma en la que la página muestra todas las demás horas, así que la última barra es su hoy. La barra de un grupo de monitores muestra cuánto tiempo pasó el propio grupo en cada estado ese día: en cada momento el grupo tiene el peor estado de sus monitores, así que los estados de un día suman el tiempo en que se comprobó al menos uno de sus monitores, y nunca más que el día.

**Horario de servicio.** El tiempo de actividad se mide las 24 horas salvo que des a la página un horario de servicio, por ejemplo de lunes a sábado de 08:00 a 20:00, en **Más ajustes** → **Horario de servicio** de la misma página **Ajustes**. Cada porcentaje y cada barra son entonces solo de ese horario, y una línea sobre los recursos dice a los visitantes cuál es. Cada barra es un día en la zona horaria del horario de servicio, el mismo para cada visitante. Un día sin él, como un domingo cerrado o un festivo, tiene una barra gris que dice **Fuera del horario de servicio**: ni activo ni caído, y sus incidentes siguen apareciendo. Las comprobaciones, los incidentes, las alertas y las notificaciones a los suscriptores siguen las 24 horas. Los SLO tienen su propio [horario de servicio](/docs/slo/introduction#horario-de-servicio).

## Grupos

La mayoría de los grupos solo necesitan un nombre.

:::steps
### Hacer clic en Nuevo grupo

Se abre **Crear nuevo grupo de la página de estado**: dos campos y luego dos secciones plegadas.

### Nombrar el grupo

Escribe el **Nombre del grupo**: el encabezado de sección que ven los visitantes.

### Anidarlo, si pertenece a otro grupo

Elige un **Grupo padre**, o déjalo en **Sin grupo padre (nivel superior)**. **Añadir un subgrupo** en los menús de un grupo lo rellena por ti.

### Crear el grupo

Haz clic en **Crear grupo de la página de estado**. El grupo aparece en el navegador, listo para recibir monitores.
:::

Los dos campos son **Nombre del grupo** (`name`) y **Grupo padre** (`parentStatusPageGroupId`). Las dos secciones plegadas contienen todo lo demás:

- **Diseño**: su cabecera plegada dice **Lista** o **Cuadrícula**. Contiene **Modo de visualización** y los ejes de una cuadrícula (consulta [Diseño de lista o de cuadrícula](#diseño-de-lista-o-de-cuadrícula)), y se abre sola en un grupo de cuadrícula.
- **Más campos**: las copias, a nivel de grupo, de las opciones de recurso:
  - **Descripción del grupo** (`description`): Markdown opcional que se muestra bajo el encabezado. Una imagen incluida se muestra a todos los visitantes.
  - **Expandir en la página de estado de forma predeterminada** (`isExpandedByDefault`): activado de forma predeterminada; indica si la sección empieza abierta o plegada para los visitantes.
  - **Mostrar estado actual del grupo** (`showCurrentStatus`): activado de forma predeterminada. Muestra un estado junto al encabezado del grupo.
  - **Agregación de estado** (`statusAggregation`): **Peor estado** de forma predeterminada; cómo agrupa el estado de sus recursos (**Peor estado**, **Interrupción parcial**, **Umbral de desconexión** o **Mejor estado**), con **Umbral de desconexión (%)** (`offlineThresholdPercent`) cuando se elige **Umbral de desconexión**.
  - **Mostrar % de tiempo de actividad** (`showUptimePercent`): desactivado de forma predeterminada, con **Seleccionar precisión de tiempo de actividad** cuando está activado.

Para cambiar un grupo, usa **Editar grupo** en la cabecera del panel, o **Editar grupo** en el menú de fila del navegador: se abre **Editar grupo de la página de estado**, con un botón **Guardar cambios**. La cabecera del panel muestra etiquetas para los ajustes activados (**Cuadrícula**, **Contraído de forma predeterminada**, **% de tiempo de actividad**), para que veas cómo está configurado un grupo sin abrir el formulario.

### Gestionar un grupo

| Dónde | Acciones |
| ----- | ------- |
| El menú de fila del navegador | **Editar grupo**, **Subir**, **Bajar**, **Mostrar ID**, **Eliminar grupo** |
| El menú **Más acciones** del panel | **Editar este grupo**, **Añadir un subgrupo**, **Subir grupo**, **Bajar grupo**, **Mostrar ID del grupo**, **Actualizar**, **Eliminar este grupo** |

Un grupo guardado sin nombre se muestra como **Grupo sin título**, buena señal de que querías escribir algo.

## Anidar grupos

Los grupos se anidan: define **Grupo padre** en el hijo, o usa **Añadir un subgrupo dentro de este grupo** en el navegador. El texto de ayuda del formulario describe la forma para la que está pensado (algo como Unidades corporativas › Región › Mercado), y cada nivel muestra el estado y el tiempo de actividad acumulados de todo lo que hay debajo.

Cuando un grupo tiene hijos, el panel de recursos muestra una fila de etiquetas **Subgrupos** que enlaza directamente con cada uno, para que recorras la jerarquía sin volver al navegador.

El anidamiento compensa en páginas grandes: un proveedor de hosting con regiones dentro de productos, o un minorista con mercados dentro de unidades de negocio. En una página con doce monitores, un solo nivel plano es más amable.

## Diseño de lista o de cuadrícula

La sección **Diseño** del formulario del grupo define el **Modo de visualización** (`viewMode`) del grupo, que cambia cómo se muestra el grupo en la página de estado.

| Si quieres… | Elige |
| --------------- | ---- |
| Mostrar una simple lista vertical de servicios, uno por fila | **Lista** (el predeterminado) |
| Mostrar el mismo servicio en varias regiones o inquilinos como una matriz | **Cuadrícula** |

Elige **Cuadrícula** y aparecen cuatro campos más:

| Campo | Qué escribir |
| ----- | ------------- |
| **Etiqueta del eje de filas** | El nombre de la dimensión de las filas, texto de ejemplo `Service`. |
| **Valores del eje de filas** | Las filas, añadidas de una en una con **Add Row** (texto de ejemplo `e.g. Auth`). |
| **Etiqueta del eje de columnas** | La dimensión de las columnas, texto de ejemplo `Region`. |
| **Valores del eje de columnas** | Las columnas, añadidas con **Add Column** (texto de ejemplo `e.g. US-East`). |

Cada monitor de un grupo de cuadrícula ocupa una celda, así que **Añadir monitor** y el cuadro de diálogo masivo piden la fila y la columna además del monitor, con tus propias etiquetas de ejes.

> [!IMPORTANT]
> Configura los ejes antes de añadir monitores. Un grupo de cuadrícula sin filas ni columnas muestra un aviso de que aún no hay dónde colocar un monitor, con un botón **Configurar la cuadrícula** que abre el formulario del grupo en su sección **Diseño**, y su botón **Añadir monitor** desaparece hasta que lo hagas.

## Ordenar lo que ven los visitantes

El orden lo decides tú, no el alfabeto:

| Qué | Cómo reordenarlo |
| ---- | ------------------ |
| Los recursos dentro de un grupo | Arrastra una fila. El panel lo dice: **Arrastra una fila para cambiar el orden que ven los visitantes**. |
| Los grupos entre sí | **Subir** / **Bajar** en el menú de fila del navegador, o **Subir grupo** / **Bajar grupo** en **Más acciones**. |
| Los recursos sin grupo | Están en **Parte superior de la página** y siempre se muestran por encima de todos los grupos, así que pon ahí lo que todo el mundo mira primero. |

**Dos casos en los que no se puede arrastrar.** Buscar en el cuadro **Search in {group}...** desactiva el reordenamiento (el panel dice `N of M shown · drag to reorder is off while filtering`), así que borra primero la búsqueda. Y los grupos de cuadrícula nunca se reordenan arrastrando, porque el lugar de un monitor viene de su fila y su columna.

Pon arriba el servicio por el que más te preguntan. Los visitantes que llegan a la página durante una caída suelen dejar de leer después de la primera pantalla.

## Añadir monitores automáticamente con reglas de monitores

Una regla de monitores añade monitores a la página por ti: describe los monitores una vez, y cada monitor que coincida acaba en el grupo que elegiste. Las encontrarás en **Reglas → Reglas de monitores**, justo debajo de Recursos en el menú lateral de la página.

:::steps
### Abrir Reglas de monitores

Abre la página de estado, elige **Reglas de monitores** en la sección **Reglas** de su menú lateral (haz clic en el título de la sección si está plegada) y haz clic en **Crear regla de monitores**.

### Indicar con qué monitores coincide

En **Coincidencia**, añade al menos una condición sobre **Etiquetas del monitor** (coincide un monitor que lleve cualquiera de ellas), **Nombre del monitor** o **Descripción del monitor**. Con dos condiciones o más, elige si un monitor tiene que cumplirlas todas o solo una. Los dos patrones admiten una expresión regular que no distingue mayúsculas y minúsculas (`^api-.*`) o un comodín `*` (`*checkout*`); `.*` coincide con todos los monitores.

### Elegir el grupo

En **Grupo**, elige **Añadir monitores a**, o déjalo vacío para añadir los monitores en la parte superior de la página. El **Nombre** de la regla se rellena a partir de él, por ejemplo "Añadir monitores a Sitio web", hasta que escribas uno propio. **Más campos** tiene las mismas opciones de visualización que un recurso y la **Descripción** de la regla; en una regla, **Mostrar % de tiempo de actividad** empieza activado.

### Guardar la regla

La regla se ejecuta al momento sobre todos los monitores que ya existen, y la lista muestra el grupo al que añade monitores en **Añade monitores a**. Una regla nueva está activada: su interruptor **Habilitado** está en su formulario de edición.
:::

Después, una regla vuelve a ejecutarse para un monitor cada vez que se crea uno o cambian sus etiquetas, su nombre o su descripción. Una regla solo quita los recursos que añadió: desactivarla o eliminarla los quita de la página, y un monitor que añadiste a mano nunca se toca. Un monitor que ya está en la página nunca se añade dos veces.

## Añadir grupos de monitores automáticamente con reglas de grupos de monitores

Cuando tu proyecto tiene activados los grupos de monitores, una regla de grupos de monitores hace con los grupos de monitores lo que una regla de monitores hace con los monitores: cada grupo de monitores que coincida se añade, como una sola fila, al grupo que elegiste. Las encontrarás en **Reglas → Reglas de grupos de monitores**, debajo de Reglas de monitores en el menú lateral de la página.

:::steps
### Abrir Reglas de grupos de monitores

Abre la página de estado, elige **Reglas de grupos de monitores** en la sección **Reglas** de su menú lateral y haz clic en **Crear regla de grupos de monitores**.

### Indicar con qué grupos de monitores coincide

En **Coincidencia**, añade al menos una condición sobre **Etiquetas del grupo de monitores** (coincide un grupo de monitores que lleve cualquiera de ellas) o **Nombre del grupo de monitores**. El nombre admite una expresión regular que no distingue mayúsculas y minúsculas (`^team-.*`) o un comodín `*` (`*checkout*`); `.*` coincide con todos los grupos de monitores.

### Elegir adónde van los grupos de monitores

En **Grupo**, elige **Añadir grupos de monitores a**, o déjalo vacío para añadir los grupos de monitores en la parte superior de la página. El **Nombre** de la regla se rellena a partir de él, por ejemplo "Añadir grupos de monitores a Sitio web". **Más campos** tiene las mismas opciones de visualización que una regla de monitores.

### Guardar la regla de grupos de monitores

La regla se ejecuta al momento sobre todos los grupos de monitores que ya existen. Cada fila que añade lleva el nombre de su grupo de monitores.
:::

Después, una regla vuelve a ejecutarse para un grupo de monitores cada vez que se crea uno o cambian sus etiquetas o su nombre. Como con las reglas de monitores, una regla solo quita las filas que añadió, y un grupo de monitores que ya está en la página nunca se añade dos veces. En Terraform, la regla es el recurso `oneuptime_status_page_monitor_group_rule`, y una fila que añadió la indica en `status_page_monitor_group_rule_id`.

## Importar grupos desde CSV

Construir a mano una jerarquía profunda es tedioso. **Importar grupos desde CSV**, en el menú de tres puntos de la cabecera de la tarjeta, abre el cuadro de diálogo **Importar grupos desde CSV**.

:::steps
### Descargar la plantilla

Haz clic en **Descargar plantilla CSV** para obtener `status-page-groups-template.csv`.

### Rellenarla

Una fila por grupo. Solo `name` es obligatorio; las columnas se enumeran más abajo.

### Subir y previsualizar

Haz clic en **Elegir archivo CSV**, elige tu archivo y después **Previsualizar importación** para comprobar qué se va a crear antes de escribir nada.

### Importar

Ejecuta la importación. Una tabla **Resultados de la importación** lista cada fila como **Creado**, **Fallido** u **Omitido**, con el motivo, para que una fila incorrecta nunca desaparezca sin avisar.
:::

| Columna | Qué define |
| ------ | ------------ |
| `name` | El nombre del grupo. Obligatorio. |
| `parentName` | El nombre del grupo dentro del cual se anida este. |
| `description` | La descripción del grupo. |
| `isExpandedByDefault` | Si la sección empieza abierta para los visitantes. |
| `showCurrentStatus` | Si se muestra un estado junto al encabezado del grupo. |
| `showUptimePercent` | Si se muestra un porcentaje de tiempo de actividad junto al grupo. |
| `uptimePercentPrecision` | Cuántos decimales usa ese porcentaje. |
| `viewMode` | `List` o `Grid`. |
| `rowAxisLabel` | El nombre de la dimensión de las filas, para un grupo de cuadrícula. |
| `rowAxisValues` | Los valores de las filas, para un grupo de cuadrícula. |
| `columnAxisLabel` | El nombre de la dimensión de las columnas, para un grupo de cuadrícula. |
| `columnAxisValues` | Los valores de las columnas, para un grupo de cuadrícula. |
| `statusAggregation` | `Worst Status`, `Partial Outage`, `Threshold` o `Best Status`. |
| `offlineThresholdPercent` | Porcentaje sin conexión (de 1 a 100), cuando `statusAggregation` es `Threshold`. |

La importación crea grupos, no recursos: añade después los monitores con **Añadir monitor**, **Añadir varios** o una regla de monitores.

## Solución de problemas

:::details «This monitor is already added to this status page»
Una página lista cada monitor una sola vez, también entre grupos. El monitor ya tiene un recurso, quizá en otro grupo o añadido por una regla de monitores. Búscalo en el navegador, elimina ese recurso y añade el monitor donde lo quieras.
:::

:::details «A status page resource needs a monitor or a monitor group to show»
La API, Terraform o un script envió un recurso sin monitor ni grupo de monitores, o un cambio que vacía lo que muestra. Envía `monitorId` o `monitorGroupId`, uno de los dos. Para apuntar un recurso al otro tipo, envía el nuevo en el mismo cambio: el anterior se vacía. Los recursos que no mostraban ninguno antes de esta regla nunca se mostraron a los visitantes, y una actualización los elimina.
:::

:::details Un monitor que añadí no aparece en la página de estado
Comprueba si el monitor está archivado: la fila de un monitor archivado se omite hasta que lo desarchives. Comprueba también el grupo: un grupo configurado para empezar plegado (**Expandir en la página de estado de forma predeterminada** desactivado) oculta sus filas hasta que un visitante lo abre.
:::

:::details No hay botón Añadir monitor en un grupo de cuadrícula
La cuadrícula aún no tiene filas ni columnas. Haz clic en **Configurar la cuadrícula**, añade los valores de los ejes en la sección **Diseño** y **Añadir monitor** vuelve.
:::

:::details No puedo arrastrar las filas
Borra el cuadro **Search in {group}...**: el reordenamiento se desactiva mientras el panel está filtrado. Los grupos de cuadrícula nunca se reordenan arrastrando.
:::

## Próximos pasos

:::cards
- [Marca y dominios de la página de estado](/docs/status-pages/branding-and-domains): Logotipo, favicon, colores del gráfico de historial y tu propio dominio.
- [Suscriptores y anuncios](/docs/status-pages/subscribers): A quién se avisa cuando cambian estos recursos.
- [Una página de estado por audiencia](/docs/status-pages/one-status-page-per-audience): El mismo monitor en muchas páginas, y un incidente que solo llega a algunas.
- [API pública](/docs/status-pages/public-api): Lee recursos, grupos y tiempo de actividad como JSON.
:::
