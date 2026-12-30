# Episodios de alertas y reglas de agrupación

Cuando se cae una base de datos, veinte monitores pueden generar veinte alertas en pocos minutos. Un episodio las reúne en un solo registro que tu equipo reconoce y resuelve a la vez, y una regla de agrupación decide qué alertas entran en él. Esta página muestra cómo funciona la agrupación, cómo configurar una regla y cómo se comporta un episodio una vez abierto.

:::cards
- [Cómo funciona la agrupación](#cómo-funciona-la-agrupación): Reglas, claves de agrupación y ventanas de tiempo.
- [Crear una regla de agrupación](#crear-una-regla-de-agrupación): Desde una plantilla con un clic, o la tuya propia.
- [Cómo se comporta un episodio](#cómo-se-comporta-un-episodio): Su gravedad, sus estados y cuándo se resuelve.
- [A quién avisa un episodio](#a-quién-avisa-un-episodio): Las políticas de guardia de la regla y las de las propias alertas.
:::

## Cómo funciona la agrupación

La agrupación se ejecuta una vez por cada alerta nueva, justo después de que se ejecuten sus políticas de guardia. La alerta se compara con tus reglas de agrupación habilitadas, de arriba abajo en la lista, y la primera regla que coincide con ella decide su episodio. Una alerta con la que no coincide ninguna regla se queda sola.

```mermaid title="Adónde va una nueva alerta"
flowchart TB
    alert["Nueva alerta"] --> rule["La primera regla<br/>que coincide con ella"]
    rule --> open(["¿Un episodio abierto<br/>tiene su clave?"])
    open -->|Sí| join["Se une a él"]
    open -->|No| reopen(["¿Uno resuelto dentro de<br/>la ventana de reapertura?"])
    reopen -->|Sí| reopened["Lo reabre"]
    reopen -->|No| enough(["¿Hay suficientes alertas<br/>que coinciden en curso?"])
    enough -->|Sí| created["Abre un episodio nuevo<br/>con todas ellas"]
    enough -->|Todavía no| waits["Espera sola"]
```

- **Las condiciones de la regla** deciden a qué alertas se aplica. Una regla sin condiciones se aplica a todas las alertas nuevas.
- **La clave de agrupación** decide qué alertas comparten un episodio: las del mismo monitor, el mismo recurso afectado, la misma gravedad, el mismo título, las de servicios que se llaman entre sí en el mapa de servicios, o la combinación por la que agrupe la regla. Una regla que no agrupa por nada pone en un solo episodio todas las alertas con las que coincide.
- **La ventana de tiempo** decide durante cuánto tiempo sigue aceptando alertas un episodio. Si está activada, una alerta solo se une si llega dentro de la ventana desde la última alerta del episodio. Si está desactivada, las alertas que coinciden siguen uniéndose hasta que el episodio se resuelve.
- **Esperar más alertas** decide cuándo se abre un episodio nuevo. Si está desactivado, que es como empieza una regla nueva, la primera alerta que coincide abre uno. Si está activado, una alerta espera sola hasta que estén en curso tantas alertas de su grupo que coinciden como hayas fijado, y entonces se abre un solo episodio con todas ellas. Consulta [Abrir un episodio solo para varias alertas](#abrir-un-episodio-solo-para-varias-alertas).

La agrupación ocurre cuando se crea una alerta. Una regla que añades hoy agrupa las alertas creadas después; no vuelve a agrupar las que ya existen.

> [!NOTE]
> Una alerta creada ya reconocida puede unirse a un episodio abierto, pero nunca abre uno, y una alerta creada resuelta no se agrupa en absoluto. Consulta [Creada ya reconocida o resuelta](/docs/alerts/index#creada-ya-reconocida-o-resuelta).

## Crear una regla de agrupación

Ve a **Alertas → Reglas → Reglas de agrupación**. La sección **Reglas** del menú lateral empieza plegada, así que despliégala primero.

### Empezar desde una plantilla

Un proyecto sin reglas de agrupación ve siete reglas ya preparadas en lugar de una lista vacía; cuando ya tienes reglas, **Crear desde plantilla** en la tarjeta las abre. **Añadir regla** guarda una con un solo clic, habilitada, al final de la lista y aplicada a todas las alertas nuevas. Edítala después como cualquier otra regla.

| Plantilla                                      | Agrupa                                                                    | Ventana de tiempo |
| ---------------------------------------------- | ------------------------------------------------------------------------- | ----------------- |
| **Agrupar alertas del mismo monitor**          | Un episodio por monitor                                                   | 30 minutos        |
| **Agrupar alertas en el mismo recurso afectado** | Un episodio por recurso afectado, aunque vengan de monitores distintos | 30 minutos        |
| **Agrupar alertas que ocurren a la vez**       | Un episodio compartido, sea cual sea el monitor                           | 10 minutos        |
| **Agrupar alertas de servicios conectados** | Un episodio para los servicios que se llaman entre sí en el mapa de servicios | 30 minutos        |
| **Agrupar alertas por gravedad**               | Un episodio por gravedad                                                  | 30 minutos        |
| **Agrupar repeticiones de la misma alerta**    | Un episodio por título de alerta, sin tener en cuenta números ni mayúsculas | 1 hora          |
| **Consolidar alertas oscilantes** | Un episodio por monitor con detección de oscilación, enfriamiento y supresión de notificaciones por alerta | 30 minutos |

### Crear la tuya

:::steps
#### Responder cómo agrupar

Haz clic en **Crear regla personalizada** debajo de las plantillas, o en **Crear regla de agrupación de alertas** en la tarjeta cuando ya tengas reglas. En el paso **Agrupación**, **Agrupar alertas por** hace una sola pregunta: **Monitor**, **Recurso afectado**, **Todo junto**, **Servicios conectados**, **Gravedad**, **Título** o **Personalizado**. El **Nombre** sigue tu respuesta hasta que escribas uno propio.

#### Fijar la ventana de tiempo

**Agrupar solo las alertas que llegan seguidas** está activado, con una ventana de 30 minutos. Cambia los minutos, o desactívalo para mantener un episodio abierto hasta que se resuelva.

#### Combinar campos, para Personalizado

**Personalizado** añade un paso **Agrupar por** con ocho interruptores: **Agrupar por monitor**, **Agrupar por gravedad de alerta**, **Agrupar por título de alerta**, **Agrupar por etiquetas de alerta**, **Agrupar por etiquetas de monitor**, **Agrupar por servicios conectados**, **Agrupar por recurso afectado** y **Agrupar por serie de alertas**. Las etiquetas agrupan por su conjunto exacto.

#### Acotarla

En **Qué alertas**, **Todas las alertas**, donde empieza una regla nueva, agrupa todas las alertas nuevas. Para acotarla, elige **Solo las alertas que cumplen las condiciones** y añade condiciones sobre monitores, gravedades, etiquetas, títulos y descripciones. Después haz clic en **Crear regla de agrupación de alertas**.
:::

Todo lo demás que puede hacer una regla está plegado en **Más campos**, al final del paso **Agrupación**, en tres grupos. Plegado, su encabezado nombra lo que contiene y dice el valor de cada ajuste que usa la regla, así que editar una regla nunca oculta lo que hace.

| Grupo                            | Ajustes                                                                                                    |
| -------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| **Guardia y propiedad**          | **Políticas de guardia** que se ejecutan cuando la regla abre un episodio, y **Propietarios del episodio**, **Notificar sobre el episodio en lugar de cada alerta**. |
| **Ciclo de vida del episodio**   | **Esperar más alertas**, un interruptor con un número, después **Reabrir episodios resueltos recientemente**, **Esperar antes de resolver un episodio** y **Resolver episodios inactivos**, **Detectar y amortiguar oscilaciones**, cada uno un interruptor con sus minutos. |
| **Detalles**                     | La **Descripción** de la regla, la **Plantilla del título del episodio**, la **Plantilla de descripción del episodio** y las **Etiquetas del episodio**. |

Las reglas se comprueban de arriba abajo en la lista, y gana la primera que coincide: arrastra una regla para cambiar su posición. Pon las reglas específicas por encima de las generales. La columna **Agrupación** de la lista dice en una frase lo que hace cada regla, por ejemplo "Un episodio por monitor".

### Abrir un episodio solo para varias alertas

**Esperar más alertas**, en **Ciclo de vida del episodio**, deja fuera de los episodios a una alerta aislada. Actívalo e indica cuántas: **Abrir un episodio cuando haya 3 alertas que coinciden en curso**, de 2 a 100.

- **Hasta entonces, cada alerta espera sola.** Una alerta que no encuentra ningún episodio abierto de su grupo al que unirse, ni uno resuelto que reabrir, no abre nada y solo ejecuta sus propias políticas de guardia, como una alerta con la que no coincide ninguna regla.
- **Después se abre un solo episodio con todas ellas.** La alerta que completa el número abre el episodio con cada alerta que esperaba. El episodio toma el título, el monitor y la gravedad de la primera de ellas y sube a la más grave, y las alertas posteriores se unen a él como de costumbre.
- **Solo cuentan las alertas en curso.** Una que se resuelve mientras tanto ya ha terminado, así que un monitor que no deja de fallar y recuperarse nunca abre un episodio por sí solo. Mientras **Agrupar solo las alertas que llegan seguidas** está activado, las alertas también deben haber llegado dentro de su ventana unas respecto de otras.
- **Cuenta por grupo.** Con **Todo junto** cuentan todas las alertas que coinciden, así que un episodio solo se abre ante una caída que dispara varios monitores a la vez. Con **Monitor**, el episodio de un monitor se abre cuando ese monitor tiene varias alertas en curso.

La columna **Agrupación** de la lista dice "Abre un episodio cuando hay 3 alertas que coinciden en curso". En la API y en Terraform son `enableMinimumAlertCount` y `minimumAlertCount`.

### Agrupar alertas de servicios conectados

Cuando un servicio falla, los servicios que lo llaman empiezan a fallar también, y cada uno genera una alerta en su propio monitor. **Servicios conectados** pone esas alertas en un solo episodio, usando el [mapa de servicios](/docs/telemetry/topology) que OneUptime dibuja a partir de tus trazas.

- Los servicios de una alerta son los que están vinculados a ella en **Recursos afectados** y los que están vinculados a su monitor.
- Una alerta se une a un episodio abierto de la regla cuando uno de sus servicios es, llama o es llamado por un servicio de una alerta que ya está en él, así que un fallo que se propaga mantiene un solo episodio.
- Conectado significa a una llamada de distancia: dos servicios que solo llaman a la misma base de datos o API externa no están conectados; de lo contrario, una dependencia a la que llama la mitad de tus servicios pondría todas las alertas en un solo episodio.
- Una alerta sin servicio se agrupa por su monitor, como lo hace **Monitor**.

Una llamada que no se ve en 30 días desaparece del mapa de servicios, y con ella la conexión. La columna **Agrupación** de la lista dice "Las alertas de servicios conectados comparten un episodio". En la API y en Terraform es `groupByConnectedServices`.

## Títulos de los episodios

Sin plantilla, un episodio recibe el nombre del monitor de su primera alerta, o los primeros 50 caracteres del título de la alerta cuando no tiene monitor. Con una **Plantilla del título del episodio** o una **Plantilla de descripción del episodio**, se rellenan estas variables. Escribe `{{` en cualquiera de los dos campos para elegir una.

| Variable               | Se rellena con                                                                                  |
| ---------------------- | ----------------------------------------------------------------------------------------------- |
| `{{alertTitle}}`       | El título de la primera alerta.                                                                 |
| `{{alertDescription}}` | La descripción de la primera alerta.                                                            |
| `{{alertSeverity}}`    | La gravedad de la primera alerta.                                                               |
| `{{monitorName}}`      | El nombre del monitor de la primera alerta.                                                     |
| `{{alertCount}}`       | Cuántas alertas contiene el episodio, reescrito a medida que se unen o salen alertas.           |

Una variable para la que la primera alerta no tiene valor, o una que no está en esta lista, se omite. Cuando la primera alerta es privada, `{{alertTitle}}` y `{{alertDescription}}` dicen "Private alert", porque el episodio no es privado. Una descripción se conserva entera, sea cual sea su longitud, y un título de más de 500 caracteres se recorta para que quepa y termina en "…". Si una regla coincide con una alerta pero no puede abrirle un episodio, el feed de la alerta muestra **Episodio no abierto** con el motivo, y puedes añadir la alerta a un episodio desde la lista de alertas.

## Cómo se comporta un episodio

Un episodio recorre tus estados de alerta, la misma lista que usan las alertas, y tiene sus propios propietarios, notas, causa raíz y notas de remediación.

- **Su gravedad sube con sus alertas.** Empieza con la gravedad de su primera alerta y toma la de cualquier alerta más grave que se le una, entendiendo por "más grave" la que está más arriba en **Alertas → Ajustes → Estados y gravedades → Gravedad de la alerta**.
- **Su estado mueve sus alertas.** Reconoce o resuelve un episodio, o llévalo a un estado propio, y cada alerta que contiene se mueve también, salvo una alerta que ya esté en ese estado o después. El movimiento de cada alerta queda en su propia cronología y su feed. En Slack y Microsoft Teams, el cambio de estado del propio episodio dice cuántas de sus alertas se movieron con él: un mensaje, no uno por alerta. Una alerta con un canal propio también recibe allí el aviso de su movimiento, como cuando se mueve por sí sola. Un canal en el que publican tus reglas de alertas y que no se entera del episodio recibe una sola vez las alertas que movió, en un mensaje que las nombra.
- **Se resuelve solo** cuando todas sus alertas están resueltas. **Esperar antes de resolver un episodio** lo mantiene abierto antes durante esos minutos, por si vuelve una alerta. También se reconoce automáticamente cuando todas sus alertas están reconocidas o resueltas, deteniendo sus políticas de guardia.
- **Puede reabrirse.** Con **Reabrir episodios resueltos recientemente** activado, una alerta que coincide y llega dentro de los minutos posteriores a la resolución del episodio lo reabre, en lugar de abrir otro. Es el único paso de vuelta hacia arriba en la lista de estados, y no reabre las alertas del episodio. Sus políticas de guardia se ejecutan entonces de nuevo, como en un episodio nuevo, salvo que esté oscilando.
- **Las alertas que se suman se anuncian juntas.** Las alertas que una regla de agrupación añade al episodio en los 10 segundos posteriores a que se sume una se nombran en una sola entrada de su feed, fechada cuando se sumó la primera de ellas, y esa entrada se publica una sola vez en el canal de Slack o Microsoft Teams del episodio. Una tormenta de mil alertas es un mensaje, no mil. Las alertas que añades tú, o mediante la API o un flujo de trabajo, se publican a medida que las añades.
- **Sus avisos van primero.** Las reglas y los avisos de guardia de un episodio nuevo se ejecutan enseguida, en el servidor que lo abrió. Sus canales de Slack y Microsoft Teams y su mensaje **Episodio creado** se ejecutan después, en un trabajo en segundo plano, y cada worker ejecuta un número fijo de estos trabajos a la vez (`RECORD_CREATED_FOLLOW_UP_CONCURRENCY`, 20 por defecto): en una avalancha de alertas, esperan su turno en la cola, y los avisos de guardia nunca esperan en ella. Un episodio resuelto antes de que se ejecute su trabajo no recibe un canal propio; su mensaje **Episodio creado** sigue llegando a los canales que nombran tus reglas. Si ese servidor se detiene a mitad de camino (un despliegue o una caída), el trabajo toma el relevo alrededor de un minuto después. Ejecuta cada paso que no terminó, y una política que ya avisó no vuelve a avisar.

> [!WARNING]
> **Resolver episodios inactivos** resuelve un episodio cuando no se le ha unido ninguna alerta nueva durante los minutos que fijes, y resuelve también cada alerta que siga abierta en él. Úsalo para el ruido que seguro que no necesita respuesta.

## A quién avisa un episodio

Una alerta nueva primero se agrupa. Sus propias políticas de guardia se ejecutan justo después, tanto si se une a un episodio como si no. Un episodio añade las suyas:

```mermaid title="Una alerta que abre un episodio avisa dos veces; una que se une, una vez"
flowchart TB
    alert["Nueva alerta"] --> grouped{"Agrupación"}
    grouped -->|"Abre un episodio"| ep["Se ejecutan las<br/>políticas del episodio"]
    grouped -->|"Se une a un episodio"| own["Se ejecutan las<br/>políticas de la alerta"]
    ep --> own
```

- **Un episodio nuevo** ejecuta las **Políticas de guardia** de la regla, más las de cualquier regla que coincida en la pestaña **Reglas de episodios** de **Alertas → Reglas → Reglas de guardia**.
- **Una alerta que se une a un episodio abierto** solo ejecuta sus propias políticas. Las del episodio no se vuelven a ejecutar. Con **Notificar sobre el episodio en lugar de cada alerta** activado, ni ella ni la alerta que abrió el episodio ejecutan sus propias políticas: solo avisa el episodio.
- **Una alerta que espera más alertas** también ejecuta solo sus propias políticas. Cuando **Esperar más alertas** está activado y las políticas de la regla son las únicas que avisan, una alerta aislada no avisa a nadie hasta que haya suficientes en curso.
- **Responder al aviso de un episodio** reconoce el episodio y, con él, cada alerta que contiene.

> [!TIP]
> Para avisar una vez por problema en lugar de una vez por alerta, pon las políticas de guardia en tus reglas de agrupación y quítalas de las alertas: de los criterios del monitor, del formulario de creación y de tus reglas de guardia de alertas.

Los propietarios del episodio también se enteran: **Episodio de alerta creado**, **El estado del episodio de alerta ha cambiado** y **Alerta añadida al episodio de alerta** están activados por correo electrónico por defecto, en **Ajustes de usuario → Ajustes de notificaciones**, en la pestaña **Alertas**. Los **Propietarios del episodio** de la regla pasan a ser propietarios de cada episodio que abre, y se les notifica como a cualquier otro propietario. Se añaden antes de que Slack y Microsoft Teams se enteren del episodio, así que una regla de notificación que pregunta quién es el propietario de un episodio publica su mensaje de creación.

## Crear un episodio a mano

:::steps
### Abrir el formulario

Ve a **Alertas → Todos los episodios** y haz clic en **Crear episodio**. Se abre el formulario **Crear nuevo episodio de alerta**.

### Describir el episodio

En **Detalles del episodio**, rellena el **Título** y, si quieres, una **Gravedad de la alerta** y una **Descripción**. **Estado inicial** y **Etiquetas** esperan en **Más campos**.

### Elegir a quién se avisa y quién es el propietario

En **Guardia y propietarios**, elige una **Política de guardia** que se ejecute cuando se cree el episodio, y sus **Propietarios**. Después haz clic en **Crear episodio**.

Cada equipo del que eres miembro está a un clic bajo **Propietarios**, y el resumen lista las reglas de propietario que añadirán más. Los propietarios que eliges, los de las reglas de propietario y las etiquetas de las reglas de etiquetas que coinciden se añaden antes de que Slack y Microsoft Teams se enteren del episodio, así que una regla de notificación que pregunta quién es el propietario de un episodio, o cómo está etiquetado, también lo publica.

### Añadir las alertas

Abre la página **Alertas miembro** del episodio, haz clic en **Añadir alertas** y marca las alertas que le pertenecen, tantas como necesites a la vez. Para empezar por las alertas, selecciónalas en la lista **Alertas** y elige **Añadir a un episodio nuevo** en **Acciones masivas** (consulta [Episodios](/docs/incidents/episodes)).
:::

Un episodio que creas tú no tiene regla de agrupación, así que la lista muestra su **Regla de agrupación** como **Manual**, y no se le aplica ningún ajuste de ciclo de vida. Aun así se resuelve solo cuando todas sus alertas están resueltas.

## Qué muestra cada página de un episodio

| Sección del menú lateral | Páginas                                                                     |
| ------------------------ | --------------------------------------------------------------------------- |
| **Vista general** | **Vista general**, **Cronología de estados**, **Alertas miembro**, **Propietarios** |
| **Investigación** | **Descripción**, **Causa raíz**, **Remediación**, **Notas privadas** |
| **Desarrolladores** | **Terraform**, **Crossplane**, **API**, **CLI**, **Asistentes de IA** |
| **Avanzado** | **Registros de auditoría**, **Eliminar episodio** |

**Desarrolladores** y **Avanzado** empiezan plegadas. En la **Vista general**, la cabecera nombra a los **Propietarios** del episodio, primero los equipos, y dice bajo cada uno de tus estados cuándo llegó a él el episodio y quién lo llevó —**Automáticamente** bajo el primero, cuando lo abrió una regla de agrupación—. La tarjeta **Qué pasó** encabeza la página —la descripción del episodio y su **Causa raíz**—, después **Alertas de este episodio** y el **Feed del episodio**, junto a la tarjeta **Detalles del episodio**: su número, su recuento de alertas, regla de agrupación y políticas de guardia. Su cabecera tiene **Reconocer** y **Resolver**, y **Marcar como {{state}}** para tus propios estados, como la de una alerta.

La página **Causa raíz** traza las métricas que hay detrás del episodio junto a su causa raíz: las de su primera alerta, la creada antes, como las traza la tarjeta de telemetría de su **Vista general**, alrededor del inicio del episodio y con sus momentos marcados, para que puedas leerlas en cualquier intervalo a su alrededor mientras escribes por qué ocurrió. Cuando esa alerta no guardó ninguna instantánea de una comprobación de métricas (una creada a mano sobre un monitor de métricas, por ejemplo), la página traza las métricas de ese monitor tal como el monitor las lee ahora, y lo indica.

**Alertas → Episodios activos** muestra los episodios que aún no se han resuelto, y la insignia a su lado los cuenta.

## Solución de problemas

:::details Una alerta nueva no se unió al episodio que esperaba
Comprueba, en este orden: que la regla está habilitada; que ninguna regla por encima coincidió antes con la alerta; que la alerta cumple las condiciones de la regla; que tiene la misma clave de agrupación que las alertas del episodio, como el mismo monitor; y, con la ventana de tiempo activada, que llegó dentro de la ventana desde la última alerta del episodio. Una alerta creada ya reconocida nunca abre un episodio, y una creada resuelta nunca se agrupa.
:::

:::details Nos avisaron dos veces por un solo problema
Se ejecutó la política de guardia propia de la alerta, y también la del episodio nuevo. Deja las políticas en la regla de agrupación y quítalas de los criterios, el formulario o las reglas de guardia de la alerta.
:::

:::details Un episodio se resolvió solo
Todas sus alertas estaban resueltas, así que el episodio se resolvió al terminar su espera. Cuando **Resolver episodios inactivos** está activado, también resuelve un episodio que no ha recibido ninguna alerta nueva durante ese tiempo.
:::

## Próximos pasos

:::cards
- [Reglas y ajustes de alertas](/docs/alerts/settings): Las demás reglas que actúan sobre las alertas y los episodios nuevos.
- [Estados y severidades de alertas](/docs/alerts/states-and-severities): Los estados por los que pasa un episodio.
- [Reglas de escalado](/docs/on-call/escalation-rules): Cómo avisan a las personas las políticas que ejecuta un episodio.
- [Configuración y automatización de incidentes](/docs/incidents/settings): Reglas de agrupación para incidentes.
:::
