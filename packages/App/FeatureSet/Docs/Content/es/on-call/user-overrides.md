# Sustituciones de usuarios

Mientras alguien está ausente, una sustitución de usuario envía los avisos que le llegarían a la persona que lo cubre, durante un tiempo fijado. Si no se nombra a nadie para cubrirlo, en su lugar lo omite: cada uno de sus turnos en una programación de guardia pasa a la siguiente persona de la rotación. Úsala para unas vacaciones, una baja por enfermedad o un turno intercambiado.

:::cards
- [Cómo cambia un aviso una sustitución](#cómo-cambia-un-aviso-una-sustitución): A quién se avisa en su lugar, y cuándo.
- [Añadir una sustitución](#añadir-una-sustitución): Quién está ausente, quién cubre, desde cuándo y hasta cuándo.
- [Editar una sustitución](#editar-una-sustitución): Cambiar quién cubre, o cuándo empieza y termina.
- [Terminar una sustitución antes](#terminar-una-sustitución-antes): Traer de vuelta a alguien antes de que termine su sustitución.
- [Una programación, una política o todas](#una-programación-una-política-o-todas): Dónde añadir una sustitución, y cuál gana.
- [Otras formas de añadir una](#otras-formas-de-añadir-una): Desde una programación y desde tus próximos turnos.
:::

## Cómo cambia un aviso una sustitución

```mermaid title="Qué hace una sustitución con un aviso"
flowchart TB
    page["Una regla avisa<br/>a alguien"] --> away{"¿Hay una sustitución<br/>vigente para ella?"}
    away -->|"No"| them["Se avisa a<br/>esa persona"]
    away -->|"Sí"| cover{"¿Nombra a<br/>quien cubre?"}
    cover -->|"Sí"| covering["Se avisa a quien<br/>cubre, en su lugar"]
    cover -->|"No"| skip["Se omite a<br/>esa persona"]
```

Mientras una sustitución está vigente, desde su inicio hasta su fin:

- Con alguien en **¿Quién cubre?**, esa persona recibe todos los avisos de la persona ausente, de cada programación, equipo y regla a los que se aplica la sustitución. El aviso le llega como dice su «Cómo contactarme».
- Sin nadie que cubra, se omite a la persona. En una programación de guardia, cada uno de sus turnos pasa a la siguiente persona de la rotación que no esté ausente; si todos en una capa están ausentes, toman el relevo las capas de debajo. Una regla que la nombra directamente, o mediante un equipo, tampoco la avisa, salvo que la sustitución sea solo para una programación, y la ejecución de la política dice que está ausente, y hasta cuándo.
- Las sustituciones no se encadenan. Si quien cubre también está ausente, sigue siendo a quien se avisa por la persona que cubre.
- Se puede elegir en **¿Quién cubre?** a alguien invitado que aún no se ha unido al proyecto, pero nada le avisa hasta que acepta su invitación, así que hasta entonces la persona ausente sigue de guardia y sigue recibiendo los avisos. El formulario lo dice en cuanto lo eliges, y también la línea que reciben los canales y el feed de la política: "🔁 Added an override on Payments: Ivy covers for @ana from Mon at 9:00 AM to Fri at 5:00 PM, but Ivy hasn't joined the project yet, so @ana is still paged until they do." Cuando empieza un turno de la persona ausente, o la sustitución empieza durante uno, se le dice que está de guardia, y por qué. Si Ivy se une durante el turno, Ivy lo toma, y se les dice a ambas personas.

Cuando termina la sustitución, los avisos vuelven a ser suyos. La **Cronología de la programación**, las capas de una programación y los feeds de calendario muestran quién tiene cada turno cubierto.

## Añadir una sustitución

:::steps
### Abrir las sustituciones

Para cubrir a alguien en una programación, abre la página **Sustituciones** de esa programación y haz clic en **Añadir sustitución**. Para cubrirlo en todas las políticas de guardia, ve a **Guardia → Programaciones → Sustituciones de usuarios**; para cubrirlo en una sola política, ve a la página **Sustituciones de usuarios** de esa política, en **Avanzado**. Allí, haz clic en **Añadir Sustitución de usuario**.

### Indicar dónde se aplica

En la página de una programación, **Se aplica a** empieza en **Esta programación**: la sustitución cambia quién está de guardia en esa programación, sean cuales sean las políticas que la usen, y en ninguna otra. Elige **Todas las políticas** para alguien que está totalmente ausente o, para los avisos de una sola política, una de las que usan la programación. Una página **Sustituciones de usuarios** no pregunta nada: sus sustituciones son para todas las políticas, o para la política en la que estás.

### Indicar quién está ausente

**¿Quién está ausente?** empieza contigo, porque registrar tu propia ausencia es el caso más habitual. Elige a otra persona para organizar su cobertura.

### Indicar quién cubre

Deja **¿Quién cubre?** en **Siguiente persona de la rotación** para omitir a la persona, o elige al compañero que se queda con todos sus avisos. La persona ausente no aparece en la lista.

### Fijar el horario

**Empieza** es ahora, salvo que elijas otra hora. Pon **Finaliza** en el momento de su regreso: tiene que ser posterior al inicio. Haz clic en **Añadir Sustitución de usuario**.
:::

Cada sustitución es una fila: **Ausente**, **Cubierto por**, **Empieza** y **Finaliza**, que se puede filtrar por inicio y por fin. **Cubierto por** muestra **Siguiente persona de la rotación** en una omisión. La página **Sustituciones** de una programación muestra todas las sustituciones que cambian quién está de guardia en ella, y **Se aplica a** dice para qué programación o política es cada una, y qué más cambia.

## Editar una sustitución

Haz clic en **Editar** en la fila de una sustitución, en la página **Sustituciones** de una programación, en cualquiera de las dos páginas **Sustituciones de usuarios** o en la lista de sustituciones de usuarios de la página **Capas** de una programación. El formulario se abre con la sustitución tal como se guardó: cámbiala y haz clic en **Guardar cambios**.

- **¿Quién cubre?** se puede cambiar hasta que termine la sustitución. Vuelve a ponerlo en **Siguiente persona de la rotación** para omitir a la persona en su lugar.
- **Empieza** se puede mover hasta que empiece la sustitución, y después se queda como está. **Finaliza** se puede mover hasta que termine la sustitución: para terminarla ahora, usa **Terminar ahora**. Ninguno de los dos se puede mover al pasado.
- **¿Quién está ausente?** no se puede cambiar, y dónde se aplica la sustitución tampoco. Para cualquiera de las dos cosas, añade una nueva sustitución.

Una sustitución que ya terminó no se puede cambiar: su **Editar** está bloqueado y dice por qué. La aplicación móvil de OneUptime edita las sustituciones con las mismas reglas.

## Terminar una sustitución antes

Para traer de vuelta a alguien antes de que termine su sustitución, haz clic en **Terminar ahora**: en el menú de la fila de la sustitución, en la página **Sustituciones** de una programación o en cualquiera de las dos páginas **Sustituciones de usuarios**, junto a ella en la lista de sustituciones de usuarios de la página **Capas** de una programación, o bajo **Finaliza** en su formulario de edición. Primero pregunta, y dice qué pasa con el tiempo que queda: quien cubre deja de cubrir a la persona, o la persona deja de ser omitida, y desde ese momento sus avisos vuelven a ser suyos. Después, la sustitución termina en el acto.

**Terminar ahora** solo se ofrece mientras una sustitución está en curso: una que aún no ha empezado no tiene nada que terminar, así que elimínala en su lugar. La aplicación móvil termina igual una sustitución en curso.

## Una programación, una política o todas

| Añadida en | Tarjeta | Se aplica a |
| --- | --- | --- |
| **Sustituciones** de una programación | **Sustituciones** | Solo esa programación, sean cuales sean las políticas que la usen |
| **Guardia → Programaciones → Sustituciones de usuarios** | **Sustituciones globales de usuarios** | Todas las políticas de guardia del proyecto, en todas las programaciones |
| **Sustituciones de usuarios** de una política | **Sustituciones de usuarios de la política de guardia** | Solo esa política, en todas las programaciones que usa |

Una sustitución en una programación va ligada a esa programación: toda política que use la programación, ahora o más adelante, sigue la sustitución. Solo cambia quién está de guardia ahí, así que una regla que nombra a la persona ausente directamente, o mediante un equipo, la sigue avisando. Para cubrir un solo turno en una sola programación, añade la sustitución ahí: la sustitución propia de una política cambia todas las programaciones que usa la política.

Dos sustituciones de la misma persona no pueden solaparse en la misma programación, ni en la misma política, ni cuando las dos son globales. El formulario, y **Omitir hasta…** en las capas de una programación, lo dicen junto a las horas en cuanto se eligen, con **Editar esa sustitución** para cambiar esa en su lugar. Una puede terminar justo cuando empieza la siguiente.

Una sustitución más específica puede solaparse con una más amplia, y se usa la más específica mientras ambas se aplican: primero la de la programación; después, para un aviso de una política, la de esa política; y después una global. El formulario lo dice. Un aviso enviado sin política, desde un workflow o desde el chat, no sigue las sustituciones de ninguna política.

Las sustituciones que ya se solapaban antes de esta regla se quedan como están. Las dos llevan la marca **Se solapa**, que dice cuál se usa: la que nombra a quien cubre antes que una omisión, luego la que empieza primero, luego la que se añadió primero. Cualquiera de las dos se puede seguir acortando, o terminar con **Terminar ahora**: solo un cambio que añade tiempo está sujeto a la regla.

## Otras formas de añadir una

- Desde una programación: en la página **Capas** de una programación, despliega una capa y haz clic en **Omitir hasta…** junto a una persona. Se abre el mismo formulario para esa programación, con esa persona ausente y la rotación cubriendo. Consulta [Cuando alguien está ausente](/docs/on-call/schedules#cuando-alguien-está-ausente).
- Desde tus próximos turnos: **Buscar cobertura** en uno de tus turnos, en **Ajustes de usuario → Perfil y calendario → Feed de calendario**, abre el formulario en la programación de ese turno, contigo ausente durante sus horas, de modo que solo queda **¿Quién cubre?**. Consulta [Próximos turnos y cobertura](/docs/on-call/calendar-feeds#próximos-turnos-y-cobertura).

Cuando alguien deja el proyecto, se elimina cada sustitución que lo nombra y que aún no ha terminado, en cualquiera de los dos lados.

## Quién puede añadir sustituciones

**Propietario del proyecto**, **Administrador del proyecto**, **Miembro del proyecto**, **Administrador de guardias** y **Miembro de guardias** pueden añadir, editar y eliminar sustituciones; **Visor** y **Visor de guardias** pueden verlas. En un rol personalizado, los permisos son **Create On-Call Policy User Override**, **Edit On-Call Policy User Override**, **Delete On-Call Policy User Override** y **Read On-Call Policy User Override**. En la **Cronología de la programación**, solo quien puede leer sustituciones ve qué turno se está cubriendo.

Una sustitución en una programación o en una política sigue el alcance de esa programación o política. Da a un equipo **Miembro de guardias** limitado a lo que le pertenece, o a su etiqueta, y sus miembros añaden, editan y eliminan sustituciones solo en esas programaciones y políticas. Una sustitución global se aplica a todas las políticas, incluidas las de otro equipo, así que añadirla, editarla o eliminarla requiere el permiso de sustituciones sobre todo el proyecto. Con uno más limitado, **Añadir Sustitución de usuario**, **Editar**, **Terminar ahora** y **Eliminar** en **Guardia → Programaciones → Sustituciones de usuarios** están bloqueados y dicen por qué. La página **Sustituciones** de una programación, **Omitir hasta…** en sus capas, **Buscar cobertura** en tus próximos turnos y la cobertura de la aplicación móvil ofrecen solo aquello en lo que puedes añadir sustituciones: la programación o las políticas que la usan. Donde no puedes en ninguna, están bloqueados y dicen por qué. Lo mismo vale para la API: una sustitución sin `onCallDutyPolicyScheduleId` ni `onCallDutyPolicyId` se rechaza para un permiso limitado a etiquetas o a lo que pertenece a un equipo.

Para que un equipo organice coberturas solo entre su propia gente, dale **Manage On-Call Policy User Overrides for Own Team**, directamente o mediante un rol personalizado. Sus miembros añaden, editan y eliminan sustituciones solo cuando la persona ausente y la persona que cubre están cada una en uno de sus equipos con este permiso; sus otros equipos no cuentan. **¿Quién está ausente?** y **¿Quién cubre?** muestran solo a la gente de esos equipos y dicen por qué, y **Editar**, **Terminar ahora** y **Eliminar** quedan bloqueados, diciendo por qué, en una sustitución que nombre a cualquier otra persona. **Omitir hasta…** en las capas de una programación queda bloqueado junto a cualquier otra persona, diciendo por qué, y la aplicación móvil muestra y bloquea de la misma forma. Para ver las sustituciones, siguen necesitando **Read On-Call Policy User Override**, o un rol que lo tenga, como **Visor de guardias**. La API, Terraform y la aplicación móvil siguen la misma regla; una clave de API, que no está en ningún equipo, no alcanza a nadie con él. Quien además tenga **Miembro de guardias**, u otro permiso que alcance a todos, no queda limitado por él.

En OneUptime Cloud, las sustituciones de usuarios necesitan el plan **Growth**.

## API

Las sustituciones de usuarios son el recurso `/api/on-call-duty-policy-user-override`:

| Campo | Qué contiene |
| --- | --- |
| `overrideUserId` | La persona ausente. Obligatorio. |
| `routeAlertsToUserId` | La persona que cubre. Omítelo para omitir a la persona en su lugar. |
| `startsAt`, `endsAt` | Cuándo empieza y termina la sustitución. Ambos son obligatorios, y el fin va después del inicio. |
| `onCallDutyPolicyScheduleId` | La programación a la que se aplica, sean cuales sean las políticas que la usen. Indica una programación o una política, no las dos. |
| `onCallDutyPolicyId` | La política a la que se aplica. Omite tanto la programación como la política para una sustitución global. |

```bash
curl -X POST https://oneuptime.com/api/on-call-duty-policy-user-override \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "projectId": "<project-id>",
      "overrideUserId": "<away-user-id>",
      "routeAlertsToUserId": "<cover-user-id>",
      "startsAt": "2026-12-22T09:00:00Z",
      "endsAt": "2027-01-05T09:00:00Z"
    }
  }'
```

Se rechaza una sustitución cuya persona ausente y cuya cobertura son la misma persona, y también una que termina antes de empezar, o que indica a la vez una programación y una política. También se rechaza una que se solapa con otra sustitución de la misma persona en la misma programación, en la misma política, o cuando las dos son globales: el rechazo nombra la sustitución con la que se solapa.

Una sustitución en una programación no tiene `onCallDutyPolicyId`, igual que una global. Para listar solo las globales, pide las que no tienen ni `onCallDutyPolicyId` ni `onCallDutyPolicyScheduleId`.

Para cambiar una sustitución, envía `PUT /api/on-call-duty-policy-user-override/<override-id>` con los campos que cambian dentro de `data`: `routeAlertsToUserId` (`null` para omitir a la persona en su lugar), `startsAt` y `endsAt`. `overrideUserId`, `onCallDutyPolicyScheduleId` y `onCallDutyPolicyId` no se pueden cambiar. Una sustitución que ya terminó no se puede cambiar, ni el inicio de una que ya empezó, y una hora que se cambia no se puede mover al pasado.

Para terminar una sustitución en curso, envía `POST /api/on-call-duty-policy-user-override/<override-id>/end-now`. Termina según el reloj del servidor, y la respuesta da su nuevo `endsAt`. Una que aún no ha empezado, o que ya terminó, se rechaza.

## Solución de problemas

:::details La persona de vacaciones recibió avisos igualmente
Comprueba dónde se aplica la sustitución. La de una programación cubre solo los turnos de la persona en esa programación, y la de la página **Sustituciones de usuarios** de una política cubre solo esa política, así que las demás siguen avisándola: añade la sustitución en **Guardia → Programaciones → Sustituciones de usuarios** para cubrir a la persona en todas partes. Comprueba también **Empieza** y **Finaliza**: las horas se muestran en tu zona horaria.
:::

:::details Cubrir a alguien en una programación cambió también otra programación
La sustitución estaba en una política, o era global: en ambos casos cambia todas las programaciones a las que llega. Elimínala, o termínala con **Terminar ahora**, y añade una en la página **Sustituciones** de la programación, donde **Se aplica a** empieza en **Esta programación**.
:::

:::details Tampoco se avisó a quien cubría
Se le avisa mediante su «Cómo contactarme» y sus métodos verificados. Búscalo en **Guardia → Preparación** y revisa la ejecución en los **Registros de ejecución** de la política.
:::

:::details No puedo añadir una sustitución
Hace falta uno de los roles anteriores y, en OneUptime Cloud, el plan **Growth**. Una sustitución global requiere el rol sobre todo el proyecto: si el rol de tu equipo está limitado a lo que le pertenece o a algunas etiquetas, añade la sustitución en la página **Sustituciones** de la programación, o en la página **Sustituciones de usuarios** de la propia política. **Omitir hasta…**, **Buscar cobertura** y la aplicación móvil ofrecen entonces solo la programación y las políticas en las que puedes añadir sustituciones, y están bloqueados donde no puedes en ninguna.
:::

:::details Una sustitución no se puede guardar porque se solapa con otra
La persona ya tiene una sustitución en parte de esas horas: en la misma programación, en la misma política, o una global cuando esta también es global. Haz clic en **Editar esa sustitución** debajo de **Finaliza** para cambiar esa en su lugar, o elige horas que no se solapen con ella.
:::

## Próximos pasos

:::cards
- [Programaciones de guardia](/docs/on-call/schedules): Rotaciones, capas y cómo omitir a alguien en una capa.
- [Línea de tiempo de guardias](/docs/on-call/schedule-timeline): Ver cada turno cubierto en todas las programaciones.
- [Feeds de calendario](/docs/on-call/calendar-feeds): Buscar cobertura para uno de tus propios turnos.
:::
