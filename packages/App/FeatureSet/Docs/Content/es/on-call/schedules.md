# Programaciones de guardia

Una programación de guardia decide quién está de guardia en cada momento. Las personas se turnan en ella: cada una está de guardia durante un tiempo y luego toma el relevo la siguiente. Añade una programación a las reglas de escalado de una política de guardia, y la política avisa a quien esté de guardia en ella cuando se ejecuta ese nivel.

> [!NOTE]
> En OneUptime Cloud, las programaciones de guardia están en el plan **Growth** y superiores. Una programación que un proyecto aún tiene sigue avisando a las personas que contiene, a través de las reglas de escalado que la nombran, después de que termine una prueba de Growth o baje el plan. Por eso, por debajo de **Growth**, la página **Programaciones de guardia** muestra la nota del plan con las programaciones que siguen configuradas debajo, donde puedes eliminarlas. Crear o cambiar una programación necesita **Growth**.

:::cards
- [Quiénes se turnan](#quiénes-se-turnan): Crea una programación con su primera rotación.
- [Capas](#capas): Apila rotaciones, limita las horas de guardia y añade cobertura de respaldo.
- [Cuando alguien está ausente](#cuando-alguien-está-ausente): Omitir a alguien en la rotación hasta que vuelva.
- [Festivos](#festivos): Guarda los festivos de tu equipo una sola vez y deja una capa sin guardia en ellos.
- [Horario de guardia](#horario-de-guardia): Indica que una programación solo debe tener a alguien de guardia durante las horas activas de sus capas.
- [API y Terraform](#crear-programaciones-con-la-api-o-terraform): Crea programaciones y sus rotaciones como código.
:::

## Quiénes se turnan

Cuando creas una programación en la página **Programaciones de guardia**, el formulario pide su **Nombre** y **¿Quiénes se turnan?**. Las personas que elijas forman la primera capa de la programación, **Layer 1**, de guardia las 24 horas.

:::steps
1. Ve a **Guardia** > **Programaciones de guardia** y haz clic en **Crear programación de guardia**.
2. Escribe un **Nombre**. Se rechaza un nombre que ya tenga otra programación del proyecto, sin importar mayúsculas, minúsculas ni espacios, para que todo selector distinga las programaciones.
3. En **¿Quiénes se turnan?**, haz clic en **Añadir usuario** y elige a las personas, en el orden en que se turnan.
4. Si quieres, abre **Más campos** para cambiar cuánto dura cada turno, la zona horaria, la descripción o las etiquetas.
5. Haz clic en **Crear programación de guardia**. La nueva programación se abre después en su página **Capas**, donde puedes cambiar la rotación o añadir más capas.
:::

Las personas se turnan de una en una, y la primera está de guardia en cuanto se crea la programación:

```mermaid title="Layer 1 con tres personas y turnos de 1 semana"
flowchart TB
    alice["Alice<br/>semana 1"] -->|"relevo"| bob["Bob<br/>semana 2"]
    bob -->|"relevo"| carol["Carol<br/>semana 3"]
    carol -->|"vuelta a la primera"| alice
```

**¿Quiénes se turnan?** es opcional. Si lo dejas vacío, la programación empieza sin capas: no pone a nadie de guardia hasta que añadas una capa en su página **Capas**. Esa página se abre con **Layer 1** lista para completar, y no se guarda nada hasta que haces clic en **Guardar cambios**. La pregunta solo se hace a quienes pueden añadir capas.

Todo lo demás espera en **Más campos**, plegado hasta que lo abras:

| Campo | Qué hace |
| --- | --- |
| **Cada turno dura** | **1 día**, **1 semana**, **2 semanas** o **1 mes**, y **1 semana** si no lo cambias. Se pregunta en cuanto alguien se turna. Cada persona está de guardia ese tiempo y luego toma el relevo la siguiente, a la hora del día en que se creó la programación. |
| **Zona horaria** | La zona horaria en la que se guardan las horas de relevo y las horas de guardia. Empieza con la tuya. Cambiarla más tarde deja cada hora tal como se lee: un relevo a las 09:00 sigue a las 09:00, y una franja del lunes sigue en lunes. Cada zona horaria sigue las reglas actuales de su región: America/Vancouver (Columbia Británica) se queda en UTC-7 todo el año desde 2026. |
| **Descripción** | Notas sobre la programación. |
| **Etiquetas** | Etiquetas para encontrar y agrupar la programación. |

Mientras alguien se turna y no se cambia nada en **Más campos**, su encabezado plegado dice lo que pasará: cada persona está de guardia una semana y luego toma el relevo la siguiente.

Alguien invitado al proyecto que aún no se ha unido también puede turnarse, pero nada le avisa hasta que acepta su invitación, y no se le dice nada. Su turno es un hueco de cobertura, y los canales y el feed de cada política de guardia que avisa a la programación lo dicen, nombrándole por el nombre escrito con su invitación, nunca por su dirección de correo: "⚠️ Nobody is paged for Payments through schedule Primary until tomorrow at 5:50 PM, when @bob takes over: Ivy is on call but hasn't joined the project yet." `/oneuptime oncall` en Slack y `oncall` en Microsoft Teams también lo dicen. Cuando se une, los avisos le llegan, se le dice qué políticas de guardia le avisan ahora, y los canales oyen "📞 Ivy has joined the project and is now on call for Payments until tomorrow at 5:50 PM, then @bob." Hasta entonces, [Preparación e informes](/docs/on-call/readiness) lo muestra, con lo que hay que hacer.

## Capas

La rotación de una programación se compone de capas, en su página **Capas**. Las capas se leen de arriba abajo: la capa más alta con alguien de guardia es la que avisa, así que pon la rotación principal arriba y la cobertura de respaldo debajo.

```mermaid title="La capa más alta con alguien de guardia es la que avisa"
flowchart TB
    start["Un nivel avisa a<br/>la programación"] --> first{"¿Alguien<br/>de guardia<br/>en la capa<br/>superior?"}
    first -->|"Sí"| pageTop["Avisar a<br/>esa persona"]
    first -->|"No"| next{"¿Alguien<br/>de guardia<br/>en la siguiente capa?"}
    next -->|"Sí"| pageNext["Avisar a<br/>esa persona"]
    next -->|"No"| gap["No se avisa<br/>a nadie<br/>un hueco de<br/>cobertura"]
```

**Añadir capa** añade una capa que empieza como la primera: de guardia desde ahora, cada persona durante una semana, las 24 horas. Despliega una capa para añadirle personas y para cambiar cuándo empieza, cada cuánto hace el relevo, cuándo hace el primer relevo y las horas en que está de guardia:

| Campo | Qué define |
| --- | --- |
| **Nombre de la capa** | Lo que cubre la capa, por ejemplo «Principal entre semana». |
| **Frecuencia** | Cuánto dura cada turno: **Diaria**, **Semanal** o **Personalizado**, que se fija en **Rotar cada**. |
| **Día y hora de relevo** | Cuándo pasa cada turno a la siguiente persona: un día y una hora para turnos contados en semanas; si no, solo la **Hora de relevo**. |
| **Horas activas** | Las horas en que la capa está de guardia, en la zona horaria de la programación: **24/7**, **Horario laboral (lun–vie, 9:00–17:00)**, **Noches laborables y fines de semana**, **Solo días laborables** o **Personalizado**, para **Horas específicas del día** u **Horas específicas de la semana**. Fuera de ellas, toman el relevo las capas inferiores. |
| **Festivos** | Un calendario de festivos en cuyos festivos la capa no está de guardia, o **Ninguno: de guardia también en festivos**. Consulta [Festivos](#festivos). |
| **Vigente desde** | En **Más campos**: cuándo entra de guardia la primera persona de la capa. |

Una franja de **Horas específicas de la semana** va del día y la hora de **Desde:** al día y la hora de **Hasta:**, y los días que muestra son los días en que está de guardia. Una franja cuyas horas caen en días distintos de aquellos con los que se guardó, como una escrita mediante la API con sus horas fechadas en otros días, o una guardada antes de que cambiara la zona horaria de su programación, se marca con **Horas activas por revisar** en su capa, y debajo indica con qué días se guardó. Sigue de guardia los días mostrados, y **Guardar cambios** la deja ahí: elige los días que quieres antes de guardar.

Con horas activas, cada franja es un turno propio. De 17:00 a 07:00 es un turno, que termina a las 07:00 de la mañana siguiente: en la **Cronología de la programación**, en los correos, en la aplicación móvil y en Slack y Microsoft Teams por igual, en la zona horaria de la programación y también las noches en que cambia la hora. El turno de una persona son todas sus franjas hasta el siguiente relevo, y se le avisa una vez en cada sentido: "You are now on-call" cuando empieza la primera franja de su turno, con cuándo termina esa franja y cuándo termina su turno, y "You are no longer on-call" cuando termina su última franja, no en cada franja. Para que te lo recuerden antes de cada franja, elige una hora en **Recordarme antes de los turnos**, como describe [Feeds de calendario](/docs/on-call/calendar-feeds#recordatorios-y-avisos-de-reasignación). Cuando otra persona está de guardia entre dos de sus franjas, por una sustitución o una capa inferior, o un cambio en las capas da la franja siguiente a otra persona, eso es un relevo y se avisa como tal. Su tiempo de guardia se sigue registrando franja a franja, y los canales y el feed de la política de guardia siguen diciendo cada vez quién está de guardia.

Para cambiar qué capa va primero, usa las flechas de la tarjeta de una capa: **Subir capa (mayor prioridad)** o **Bajar capa (menor prioridad)**.

Los cambios en quién se turna esperan a que los guardes, así que puedes hacer varios y revisarlos antes de que cambie el turno de nadie. Arrastra personas a un nuevo orden, añade o quita personas, sube o baja una capa o elimina una, y la página muestra cada cambio antes de guardarlo:

- Quien añadiste aparece marcado como **Nuevo**, y quien arrastraste a otro lugar, como **Movido**. Las personas que quitaste aparecen en **Se quitan al guardar**, cada una con **Deshacer**.
- Una capa que eliminas indica que se eliminará al guardar, con **Deshacer**.
- Cada capa y la programación final muestran la rotación como quedará. La programación final aparece marcada con **Incluye cambios sin guardar**.
- Una barra al pie de la página enumera los cambios, con **Guardar cambios** y **Descartar**.

**Guardar cambios** guarda todos los cambios a la vez. Quién está de guardia se calcula entonces una sola vez, para las capas tal como quedan guardadas: quien entra o sale de guardia, o es el siguiente, recibe el aviso una vez, no una por cada cambio. **Descartar** devuelve las capas a como estaban la última vez que se guardaron. Salir de la página antes de guardar te pregunta primero: **Guardar cambios** guarda y luego sale, **Seguir editando** te deja en ella, y **Descartar cambios** sale sin guardar.

Si otra persona cambió las capas después de que abrieras la página, tus cambios no se guardan encima de los suyos. La barra lo indica, y **Recargar capas** muestra las capas como están ahora, para que vuelvas a hacer tus cambios. Una capa añadida con **Añadir capa** y un cambio en los ajustes de una capa también esperan a **Guardar cambios**.

Cada persona tiene su propio color, para que puedas seguirla de un vistazo: en cada capa, en la programación final y sus sustituciones, y en la **Cronología de la programación**. En una programación de hasta ocho personas no hay dos con el mismo color, y añadir a alguien nunca cambia el color de los demás.

## Cuando alguien está ausente

Cuando alguien se va de vacaciones, omítelo hasta que vuelva. En la página **Capas** de la programación, despliega una capa y haz clic en **Omitir hasta…** junto a su nombre. Se abre el formulario de ausencias con esa persona en **¿Quién está ausente?**, **Siguiente persona de la rotación** en **¿Quién cubre?** y **Empieza** desde ahora: pon en **Finaliza** cuándo vuelve y guárdalo. **Se aplica a** dice dónde se omite a esa persona: empieza en **Esta programación**. Elige **Todas las políticas** para alguien que está totalmente ausente, o una sola política que use la programación. Si ya tiene una ausencia a esas horas, el formulario lo dice junto a las horas mientras las eliges, con **Editar esa sustitución** para cambiar esa en su lugar.

Mientras está ausente:

- Cada uno de sus turnos pasa a la siguiente persona de la capa que no esté ausente: en esta programación o, con **Todas las políticas**, en cada programación en la que esté. Los turnos de los demás no se mueven, y los suyos vuelven a ser suyos en cuanto vuelve.
- Si todos en una capa están ausentes, la capa no tiene a nadie de guardia y las capas de debajo toman el relevo. La capa muestra **Todos en esta capa están ausentes ahora mismo**.
- Con **Todas las políticas**, las reglas de escalado que la avisan directamente, o a través de un equipo, también la omiten. La ejecución de la política indica que está ausente y hasta cuándo.
- Su fila en la capa indica hasta cuándo está ausente, y la programación final y la **Cronología de la programación** muestran quién tiene cada uno de sus turnos. En el calendario de la programación final, cada uno de esos turnos lleva la marca **⇄** y nombra a las dos personas: quién está de guardia y de quién es el turno.

Si eliges a alguien en **¿Quién cubre?**, es esa persona, y no la rotación, quien se queda con los turnos de la persona ausente en esta programación. Con **Todas las políticas**, recibe todos los avisos de la persona ausente, de cada programación y cada política.

Una ausencia añadida así aparece en la página **Sustituciones** de la programación, con todas las demás sustituciones que cambian quién está de guardia aquí, y con lo que cada una cambia además, y entre las sustituciones de usuarios de la programación en su página **Capas**. En ambas, **Terminar ahora** hace que la persona vuelva antes. Si el rol de tu equipo está limitado a lo que le pertenece o a algunas etiquetas, **Se aplica a** ofrece solo aquello en lo que puedes añadir sustituciones; si son varias políticas y no la programación, las marcas en **Políticas de guardia**, con una sustitución por política. **Omitir hasta…** solo está bloqueado y dice por qué donde no puedes en ninguna. Consulta [Sustituciones de usuarios](/docs/on-call/user-overrides).

Con la API, una sustitución de usuario (`/api/on-call-duty-policy-user-override`) creada sin `routeAlertsToUserId` omite a la persona de `overrideUserId` desde `startsAt` hasta `endsAt`, en la programación de `onCallDutyPolicyScheduleId`, o en todas partes si no se indica ninguna.

La **Vista general** de una programación tiene una tarjeta **Usado por**: las políticas de guardia cuyas reglas de escalado avisan a quien está de guardia, con las reglas que lo hacen. Si ninguna lo hace, lo dice y enlaza a las políticas de guardia. Eliminar la programación, en su página o desde la lista, dice primero qué políticas avisan a través de ella. Las políticas que no puedes abrir se cuentan, pero no se nombran. Una programación que tiene el mismo nombre que otra programación, de cuando los nombres no tenían que ser distintos, aparece marcada como **Mismo nombre que otra programación** en la lista **Programaciones de guardia**, que indica cuántas hay: compara sus capas y luego cambia el nombre de una con **Cambiar nombre** en su fila.

## Festivos

Los festivos se guardan una sola vez, en un calendario de festivos, en lugar de con una sustitución para cada persona en cada festivo:

:::steps
1. Ve a **Guardia** > **Calendarios de festivos** y haz clic en **Crear Calendario de festivos**. Ponle un **Nombre**, como «Dinamarca».
2. En la página del calendario, haz clic en **Añadir Festivo** por cada festivo, con su **Nombre** y su **Primer día**, y un **Último día** para un festivo de más de un día.
3. En la página **Capas** de una programación, despliega una capa, elige el calendario en **Festivos** y haz clic en **Guardar cambios**.
:::

En lugar de añadir los festivos a mano, un calendario puede seguir un calendario público de festivos: en **Enlace del calendario**, en su página, haz clic en **Añadir enlace** y pega el enlace iCal (.ics) de ese calendario. OneUptime lo lee al momento y después cada día, y conserva sus eventos de todo el día como festivos, así que los del año que viene ya están ahí sin que nadie los añada a mano. El enlace se guarda cifrado y no se vuelve a mostrar: la tarjeta muestra el sitio desde el que se lee, cuándo se leyó por última vez y qué falló si una lectura no salió bien.

Un calendario lo comparte todo el proyecto: lo pueden seguir las programaciones de cualquier equipo. Por eso, crear, editar o eliminar uno, o un festivo suyo, requiere un permiso de programaciones de guardia [con alcance sobre todos los recursos del proyecto](/docs/permissions/index#alcance-hasta-dónde-llega-un-permiso-concedido). Si tu rol se limita a lo que te pertenece o a algunas etiquetas, los botones están bloqueados e indican el motivo; sigues viendo todos los calendarios y puedes elegir uno para una capa de tus propias programaciones.

En cada festivo, desde el inicio del día hasta su final en el reloj de la programación, nadie de la capa está de guardia:

- Las capas de debajo toman el relevo, como hacen fuera de sus horas activas. Si no hay ninguna capa debajo, no se avisa a nadie.
- Los turnos siguen como siempre: un festivo no mueve el turno de nadie.
- Quien se une a la capa más tarde queda sin guardia en los festivos desde el primer momento, sin tener que añadir nada para esa persona.
- La tarjeta de la capa nombra el calendario, y la capa, la programación final, la **Cronología de la programación** y los feeds de calendario dejan fuera los festivos.

Por ejemplo, una capa de guardia de lunes a viernes de 08:00 a 16:00 en Europe/Copenhagen, sin guardia en un calendario que incluye el 25 de diciembre, no tiene a nadie de guardia el viernes 25 de diciembre de 2026, y vuelve a estar de guardia desde las 08:00 del lunes 28 de diciembre. Una regla de guardia que solo avisa en horario laboral puede dejar fuera los mismos festivos: consulta [Reglas y ajustes de alertas](/docs/alerts/settings) y [Configuración y automatización de incidentes](/docs/incidents/settings). También puede hacerlo el [horario de servicio](/docs/slo/introduction#horario-de-servicio) de un SLO o de una página de estado.

## Horario de guardia

Una programación cubre las 24 horas salvo que se indique lo contrario: cualquier momento en que nadie esté de guardia en ella es un hueco de cobertura. Para un equipo de guardia solo en horario de oficina, cuyas capas están activas de lunes a viernes de 08:00 a 16:00, eso convierte cada tarde y cada fin de semana en un hueco.

Para tener a alguien de guardia solo durante las horas activas de las capas, abre la **Vista general** de la programación y activa **Solo durante las horas activas de las capas** en la tarjeta **Horario de guardia**. Se guarda en cuanto lo cambias, y está desactivado en todas las programaciones hasta que lo activas. El horario de guardia de la programación son entonces las horas en que al menos una de sus capas está activa: las **Horas activas** de cada capa, desde que empieza la capa, sin sus **Festivos**. Fuera de ellas es fuera de horario, cuando no debe haber nadie de guardia:

- La programación final dice **Fuera de horario** y hasta cuándo, en lugar de un hueco, y cuenta solo el horario de guardia cuando dice cuánto está cubierto.
- La **Cronología de la programación** no dibuja ningún hueco fuera del horario de guardia, y dice **Fuera de horario** bajo el nombre de la programación.
- La lista **Programaciones de guardia** y las políticas de guardia que avisan a través de la programación también dicen **Fuera de horario**, y la salud de la configuración no la cuenta como una programación sin nadie de guardia.
- Un hueco dentro del horario de guardia sigue siendo un hueco, y se avisa de él como antes.

Ningún aviso se pierde por estar fuera de horario. Cuando un aviso pasa por todas las reglas de escalado sin llegar a nadie mientras una programación a la que avisan sus reglas está fuera de horario, su ejecución espera como **Esperando**, dice cuándo empiezan los avisos y vuelve a avisar desde la primera regla de escalado cuando empieza el horario de guardia de la programación. Si el incidente o la alerta se reconoce o se resuelve antes, la ejecución termina sin avisar. Un aviso de prueba no espera: muestra lo que haría un aviso ahora.

Un horario de guardia que no vuelve a empezar en los próximos 62 días no es fuera de horario: si entonces no hay nadie de guardia, es un hueco. Mientras una programación cubre las 24 horas, su programación final y su página **Capas** indican cuándo sus huecos caen fuera de las horas activas de las capas, con un enlace al interruptor.

## Crear programaciones con la API o Terraform

Las programaciones de guardia son el recurso `/api/on-call-duty-policy-schedule`; sus capas y las personas que contienen son los recursos `/api/on-call-duty-schedule-layer` y `/api/on-call-duty-schedule-layer-user`.

- Crear una programación con `firstLayerUsers` (una lista de identificadores de usuario, en el orden en que se turnan) en sus `miscDataProps` le da su primera capa, como hace el panel: **Layer 1**, de guardia desde ahora, las 24 horas. `firstLayerRotation` indica cuánto dura cada turno, como una rotación del tipo `{"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": 1}}`; sin ella, una semana. Cada usuario debe ser miembro del proyecto y quien llama debe poder crear capas; si no, la programación no se crea.
- Una programación creada sin ellos no tiene capas, como antes; el recurso de programaciones de Terraform no los envía.
- Una capa creada sin `rotation` hace el relevo cada semana, y una sin `restrictionTimes` está de guardia a todas horas, como empieza una capa nueva en el panel.
- Los calendarios de festivos son el recurso `/api/holiday-calendar`, y sus festivos, el recurso `/api/holiday`: el `startsOn` y el `endsOn` de un festivo son fechas como `2026-12-25`, y el `calendarUrl` de un calendario, su enlace iCal, se puede escribir pero nunca se devuelve al leerlo. El `holidayCalendarId` de una capa es el calendario en cuyos festivos no está de guardia; `null` la vuelve a poner de guardia en festivos.
- El `coversOnlyActiveHours` de una programación, `false` salvo que se indique, es `true` cuando solo debe haber alguien de guardia durante las horas activas de sus capas. `rosterOffHoursUntil` es de solo lectura: mientras la programación está fuera de horario, indica cuándo empieza su horario de guardia.
- Los `restrictionTimes` de una capa, sus horas activas, nombran su tipo en `restrictionType`: `None` (de guardia a todas horas), `Daily` o `Weekly`. También se lee `restictionType`, su grafía antigua sin la segunda "r", y cada respuesta lleva el tipo en ambas, así que un cliente o una configuración de Terraform escritos con cualquiera de ellas siguen funcionando; la capa se guarda con `restrictionType`. `restictionType` en las respuestas está obsoleto: las respuestas lo llevan hasta la primera versión principal publicada el 1 de junio de 2027 o después, y las escrituras siempre lo leerán. Escribe `restrictionType`.
- Una franja `Weekly`, `{"startDay", "startTime", "endDay", "endTime"}`, está de guardia los días que nombra: su `startTime` y su `endTime` deben caer en su `startDay` y su `endDay` en la zona horaria de la programación. Una franja cuya hora cae en otro día se rechaza con un `400` que nombra la franja, el día en que cae su hora y una hora del día nombrado para enviar en su lugar. Un día que se omite es el día en que cae su hora. Una franja que se devuelve exactamente como la tiene la capa no se vuelve a juzgar, así que un cliente que lee una capa y la vuelve a escribir no se rechaza por ello. En una programación sin zona horaria, cuyas horas se leen en UTC, una hora solo se rechaza cuando no cae en su día en ninguna zona horaria.
- Al actualizar OneUptime, cada franja guardada cuyas horas caen en días distintos de los que nombra, y en ninguna zona horaria en esos días, se mueve a los días que nombra a la misma hora del día, y se vuelve a calcular quién está de guardia. Una franja cuyas horas caen en sus días en otra zona horaria, como puede pasar con una fijada en otra zona o guardada antes de que cambiara la zona horaria de su programación, se deja como está, avisando como hasta ahora, y se marca con **Horas activas por revisar**.
- Cambiar la `timezone` de una programación de una zona a otra lleva los `startsAt`, `handOffTime` y `restrictionTimes` de sus capas al reloj de la nueva zona: cada uno marca allí la misma fecha, el mismo día y la misma hora del día que antes. Dar a una programación su primera zona horaria, o quitársela, mantiene los instantes como están.
- Una escritura que dejaría una capa de guardia en ningún momento se rechaza con un `400` que nombra la clave: un tipo que falta, desconocido o distinto en las dos grafías (una actualización toma el que difiere del tipo actual de la capa); una franja `Daily` cuyos `startTime` y `endTime` no son fechas y horas (`"09:00"` solo se rechaza); una restricción `Weekly` sin `weeklyRestrictionTimes`; o una franja que empieza y termina a la misma hora. Una `rotation` cuyo `intervalType` no es `Hour`, `Day`, `Week`, `Month` ni `Year` se rechaza del mismo modo.
- Una capa guardada antes de que se rechazaran estas escrituras, sin un tipo que se leyera, nunca estaba de guardia. Al actualizar OneUptime, cada una de esas capas se lee según las horas que contiene, se guarda así y se vuelve a calcular quién está de guardia en su programación, de modo que a sus personas se les avisa desde entonces y se les informa de ello.
- Un cambio en las capas de una programación y en las personas que contienen, hecho con la API o Terraform, se avisa como un solo cambio: quién está de guardia se calcula cuando las capas llevan medio minuto sin cambios, y quien entra o sale de guardia, o es el siguiente, recibe el aviso una vez, no una por cada capa o persona escrita. Las alertas van a quien las capas ponen de guardia en cuanto se guarda cada cambio.
- Para cambiar de una vez quién hace turnos en las capas de una programación, como hace **Guardar cambios** en la página **Capas**, lee las capas con `GET /api/on-call-duty-policy-schedule/<schedule-id>/layers` y devuélvelas, cambiadas, a `POST /api/on-call-duty-policy-schedule/<schedule-id>/save-layers`. Enumeran cada capa que la programación conserva, la de mayor prioridad primero, cada una con sus personas en el orden de sus turnos: quien ya está en una capa, por su `layerUserId`; quien se añade, solo por su `userId`. `deletedLayerIds` enumera las capas que se eliminan.
- Un guardado se escribe entero o no se escribe, y quién está de guardia se calcula una sola vez, en el acto. Uno hecho después de que otra persona cambiara las capas se rechaza con 409, porque su `basedOnVersion` ya no es el de las capas: vuelve a leer las capas y haz el cambio sobre lo que hay ahora. El recurso de Terraform `oneuptime_on_call_schedule_layers` guarda así las capas de una programación.

```bash
curl -X POST https://oneuptime.com/api/on-call-duty-policy-schedule \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "projectId": "<project-id>",
      "name": "Primary on-call",
      "timezone": "Europe/Berlin"
    },
    "miscDataProps": {
      "firstLayerUsers": ["<user-id-1>", "<user-id-2>", "<user-id-3>"],
      "firstLayerRotation": {"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": 1}}
    }
  }'
```

```bash
curl -X POST https://oneuptime.com/api/on-call-duty-schedule-layer \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "name": "Nights",
      "onCallDutyPolicyScheduleId": "<schedule-id>",
      "startsAt": "2026-11-23T08:00:00.000Z",
      "handOffTime": "2026-11-30T08:00:00.000Z",
      "rotation": {"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": {"_type": "PositiveNumber", "value": 1}}},
      "restrictionTimes": {"_type": "RestrictionTimes", "value": {
        "restrictionType": "Daily",
        "dayRestrictionTimes": {
          "startTime": {"_type": "DateTime", "value": "2026-01-05T17:00:00+01:00"},
          "endTime": {"_type": "DateTime", "value": "2026-01-05T07:00:00+01:00"}
        }
      }}
    }
  }'
```

```bash
curl -X PUT https://oneuptime.com/api/on-call-duty-schedule-layer/<layer-id> \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "restrictionTimes": {"_type": "RestrictionTimes", "value": {
        "restrictionType": "Weekly",
        "weeklyRestrictionTimes": [{
          "startDay": "Monday",
          "startTime": {"_type": "DateTime", "value": "2026-01-05T09:00:00+01:00"},
          "endDay": "Friday",
          "endTime": {"_type": "DateTime", "value": "2026-01-09T17:00:00+01:00"}
        }]
      }}
    }
  }'
```

```bash
curl https://oneuptime.com/api/on-call-duty-policy-schedule/<schedule-id>/layers \
  -H "apikey: $ONEUPTIME_API_KEY"

curl -X POST https://oneuptime.com/api/on-call-duty-policy-schedule/<schedule-id>/save-layers \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "basedOnVersion": "<the version the read answered>",
    "layers": [
      {
        "layerId": "<layer-id>",
        "users": [
          {"layerUserId": "<row-of-user-2>", "userId": "<user-id-2>"},
          {"layerUserId": "<row-of-user-1>", "userId": "<user-id-1>"},
          {"userId": "<user-id-4>"}
        ]
      }
    ],
    "deletedLayerIds": []
  }'
```

## Próximos pasos

:::cards
- [Reglas de escalado](/docs/on-call/escalation-rules): Haz que un nivel de una política de guardia avise a esta programación.
- [Línea de tiempo de guardias](/docs/on-call/schedule-timeline): Ve todas las programaciones lado a lado, con sus huecos de cobertura.
- [Feeds de calendario](/docs/on-call/calendar-feeds): Lleva los turnos a Google Calendar, Outlook o el Calendario de Apple.
- [Cómo contactarme](/docs/notifications/on-call-rules): Decide cómo te llega un aviso mientras estás de guardia.
:::
