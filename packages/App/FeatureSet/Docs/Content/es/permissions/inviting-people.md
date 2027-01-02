# Invitar a personas

Las personas entran en un proyecto por invitación. Usted invita la dirección de correo de una persona a un equipo, la persona acepta y, desde entonces, su equipo decide qué puede hacer. Esta página muestra cómo invitar a personas, qué ven y cómo cambiar o retirar su acceso más adelante.

:::cards
- [Invitar a alguien](#invitar-a-alguien): Una dirección de correo y un equipo.
- [Aceptar una invitación](#aceptar-una-invitación): Lo que ve y hace la persona invitada.
- [Cambiar los equipos de alguien](#cambiar-los-equipos-de-alguien): Darle más acceso, o menos.
- [Quitar a alguien](#quitar-a-alguien-del-proyecto): Lo que se lleva salir del proyecto.
:::

## Cómo funciona una invitación

```mermaid title="De una invitación a un miembro"
flowchart TB
    invite["Usted invita un correo<br/>a un equipo"] --> sent["Invitación enviada:<br/>aún sin acceso"]
    sent --> mail["Recibe un correo:<br/>crear una cuenta<br/>o iniciar sesión"]
    mail --> decide{"¿Acepta?"}
    decide -->|"Aceptar"| member["Miembro: se aplican<br/>los permisos del equipo"]
    decide -->|"Rechazar"| deleted["La invitación<br/>se elimina"]
```

- **Su equipo decide qué puede hacer.** Nadie tiene permisos propios: una persona puede hacer lo que permiten los equipos de los que forma parte. Consulte [Usuarios, equipos y permisos](/docs/permissions/index).
- **No se concede nada hasta que acepta.** Una invitación pendiente aparece como **Invitación enviada** y no da acceso al proyecto. En un servidor autoalojado, un administrador maestro puede [hacer que las personas se unan sin invitación](#añadir-personas-sin-invitación).
- **Una aceptación vale para todo el proyecto.** Aceptar una invitación acepta todas las demás invitaciones que la persona tenga en el mismo proyecto. Un miembro al que añade después a otro equipo está en él al instante, sin nada que aceptar.

## Antes de empezar

- **Un rol que pueda invitar.** Propietario del proyecto, Administrador del proyecto o un rol con el permiso **Invite New Members**. Solo puede invitar a personas a un equipo cuyos permisos usted mismo tenga, porque una invitación les da el acceso del equipo.
- **En OneUptime Cloud, espacio en su plan.** Cada persona del proyecto es un asiento en su factura desde el momento en que se la invita. El plan Free tiene espacio para una persona. Consulte [Facturación y uso](/docs/configuration/billing#su-plan-y-sus-asientos).
- **Sin SCIM Push Groups.** Mientras su proveedor de identidad gestione los equipos del proyecto mediante SCIM Push Groups, las personas se invitan y se quitan allí, no en OneUptime.

## Invitar a alguien

:::steps
### Abrir Usuarios

Vaya a **Productos → Ajustes → Usuarios**. La lista **Usuarios** muestra a todas las personas del proyecto, sus equipos y si ya se unieron.

### Hacer clic en Invitar usuario

Haga clic en **Invitar usuario**. Se abre el diálogo **Invitar a un nuevo usuario**.

### Escribir su dirección de correo

Escriba su dirección en **Correo electrónico**. Mientras escribe, **Correo electrónico** sugiere a las personas del proyecto por nombre o dirección, e indica quién está **Invitado** y quién **Ya está en este equipo**: haga clic en una para rellenar su dirección. En un servidor autoalojado, a un administrador maestro también se le ofrecen las demás cuentas del servidor, marcadas como **Aún no está en este proyecto**, y también a quien pueda invitar a personas, una vez que un administrador maestro lo permita en el Admin Dashboard. Para una dirección que escriba usted, el diálogo también pide un **Nombre**, que es opcional: si esa persona aún no tiene cuenta de OneUptime, se creará con ese nombre. Hasta que acepte, el proyecto la muestra con ese nombre, o solo con su dirección, nunca con el nombre ni la foto de su propia cuenta. Los formularios de invitación del Admin Dashboard sugieren personas de la misma manera.

### Elegir su equipo

**Equipo** empieza en el equipo de miembros del proyecto: el equipo que tiene Miembro del proyecto para todo el proyecto, o si no, el llamado Members. Elija otro equipo para darle más acceso, o menos. **Equipo** queda vacío cuando el proyecto no tiene ese equipo, o cuando usted no podría invitar a nadie a él.

### Enviar la invitación

Haga clic en **Invitar**. OneUptime envía la invitación por correo y abre la página de la persona. Aparece como **Invitación enviada** hasta que acepta.

En un servidor autoalojado que aún no puede enviar correos electrónicos, no sale ningún correo y la persona aparece como **Invitado**. Un administrador maestro ve primero **Envíale su enlace de invitación**: copie el enlace, envíeselo usted mismo y luego haga clic en **Hecho**. Cualquier otra persona pide al administrador del servidor que [configure el correo](/docs/emails/smtp#abrir-el-formulario). Configurar el correo más tarde no envía las invitaciones hechas antes: la persona entra con su enlace de invitación, o registrándose con la dirección invitada.
:::

> [!TIP]
> Invite a las personas al equipo más restringido que les permita hacer su trabajo. Puede añadirlas a más equipos después, y cada equipo al que se unen amplía lo que pueden hacer.

## Aceptar una invitación

El correo de invitación nombra el proyecto y a quien la invitó. Su botón es **Create Your Account** para quien aún no tiene cuenta de OneUptime y **Sign In to OneUptime** para quien ya tiene una. Cuando el SSO vaya a gestionar su inicio de sesión, porque el proyecto gestiona el inicio de sesión de sus personas con SSO y también todos los demás proyectos a los que pertenece, o porque todo el servidor exige SSO, el correo lo dice en su lugar, y su botón es **Sign In with SSO**.

**Create Your Account** abre la página de registro con su dirección y el nombre que usted escribió ya rellenados, y dice qué proyecto la invitó y quién. Registrarse allí la une al proyecto, sin nada más que aceptar. **Sign In with SSO** abre la misma página, que ofrece inicio de sesión único en lugar de una contraseña: iniciar sesión allí con uno de los proveedores de identidad del proyecto la une al proyecto.

En un servidor autoalojado que aún no puede enviar correos electrónicos, nadie recibe un correo: el enlace de invitación que recibe en su lugar abre la misma página de registro, o la página de inicio de sesión para quien ya tiene una cuenta.

Quien inicia sesión, o se registra de otra forma, acepta en uno de dos lugares:

| Dónde está | Qué ve | En qué hace clic |
| --- | --- | --- |
| Aún en ningún proyecto | La invitación, en la página a la que llega tras iniciar sesión | **Aceptar y unirse**, o **Rechazar** |
| Ya en otro proyecto | La invitación pendiente en la campana de arriba a la derecha, que abre **Invitaciones del proyecto** | **Aceptar**, o **Rechazar** |

Al aceptar entra en el proyecto al instante, con los permisos de su equipo y la configuración de notificaciones con la que empieza cada miembro: consulte [Con qué empieza](/docs/notifications/index#con-qué-empiezas). Rechazar elimina todas sus invitaciones al proyecto, así que para unirse más tarde hace falta una nueva.

## Añadir personas sin invitación

En un servidor autoalojado que usa una sola organización, un administrador maestro puede hacer que todos se unan al instante: quien se añade a un equipo ya está en él, en todos los proyectos, sin ninguna invitación que aceptar. Está desactivado hasta que un administrador maestro lo activa, y OneUptime Cloud no lo tiene.

:::steps
### Abrir los ajustes de inicio de sesión

En el Admin Dashboard, vaya a **Ajustes → Autenticación**.

### Activarlo

Active **Añadir personas a equipos sin invitación** y haga clic en **Añadir sin invitación**. OneUptime le pide antes [confirmar que es usted](/docs/introduction/your-account#confirmar-que-eres-tú): ninguna clave API puede activarlo.
:::

Desde entonces vale para todas las personas que se añaden a un equipo, en el panel, con la API, con Terraform o con Preguntar a la IA:

- **Se unen al instante.** Aparecen como **Miembro**, y un correo les dice a qué proyecto se las ha añadido. Quien se añade a varios equipos de un proyecto en una hora recibe un solo correo.
- **Aún no necesitan una cuenta.** OneUptime crea una para la dirección y le envía el enlace para terminar de crearla, incluso con el registro desactivado. Solo quien pueda leer el correo de esa dirección puede usar la cuenta.
- **Todo lo demás sigue valiendo.** Solo puede añadir personas a un equipo cuyos permisos usted mismo tenga, y un proyecto que exige SSO lo sigue pidiendo antes de dejarlas entrar.
- **Las invitaciones ya enviadas siguen esperando.** La persona las acepta como antes. También quedan aceptadas cuando la añade a otro equipo del proyecto.

> [!WARNING]
> Déjelo desactivado si el servidor aloja más de una organización. De lo contrario, cualquiera que pueda añadir personas a un equipo podría traer a su proyecto cualquier cuenta del servidor sin preguntar a su titular. El proyecto ve el nombre y la foto de esa persona, y sus reglas de inicio de sesión, como exigir SSO, se le aplican.

## Ver quién está en el proyecto

**Usuarios** tiene una fila por persona:

| Columna | Qué muestra |
| --- | --- |
| **Usuario** | Su nombre y su dirección de correo. Hasta que acepte, el nombre que usted escribió para esa persona, si lo hay. |
| **Equipos** | Cada equipo del proyecto del que forma parte, o al que está invitada. |
| **Estado** | **Miembro** una vez que se unió, con el número de invitaciones a otros equipos que aún no aceptó. **Invitación enviada** hasta entonces, **Correo no enviado** cuando el servicio de correo rechazó su último correo de invitación, o **Correo rebotado** cuando su propio servidor de correo lo rechazó. En un servidor autoalojado que aún no puede enviar correos electrónicos, **Invitado** en su lugar: la invitación se crea, pero no se envía ningún correo. |

Filtre la lista por **Usuario**, **Estado** o **Equipo**. Haga clic en una fila para abrir la página de la persona:

| Página | Para qué sirve |
| --- | --- |
| **Perfil** | Su nombre, su dirección de correo, su foto y su ID de usuario. |
| **Equipos** | Los equipos de los que forma parte. Añada o quite un equipo aquí. |
| **Preparación**, **Métodos de notificación**, **Cómo contactarme** | Si se le puede avisar de una guardia, y cómo. Lo ven los Propietarios del proyecto, los Administradores del proyecto, la propia persona y quien pueda leer las reglas de notificación de los demás. Consulte [Preparación e informes](/docs/on-call/readiness). |
| **Campos personalizados** | Los campos personalizados del proyecto para personas, si los tiene. |
| **Eliminar del proyecto** | Sacarla del proyecto. |

## Cambiar los equipos de alguien

:::steps
### Abrir su página Equipos

En **Usuarios**, haga clic en la persona y luego en **Equipos**.

### Añadirla a un equipo

Haga clic en **Invitar**, elija el **Equipo** y haga clic en **Invitar** en el diálogo. Un miembro está en el nuevo equipo al instante. Quien aún no se unió recibe una invitación más, y aceptar cualquiera de las dos acepta ambas.

Su proyecto envía por correo a una persona como máximo una invitación por hora. Una invitación dentro de la hora siguiente al último correo, a otro equipo o después de quitarla, se crea, pero no sale un segundo correo hasta que la persona acepte o rechace una de ellas. **Reenviar invitación** en el menú de la fila de la persona en **Usuarios** sigue enviando uno.

### Quitarla de un equipo

Haga clic en **Eliminar** en la fila del equipo. Si es el último equipo al que se unió, quitarlo la saca del proyecto, y el diálogo lo dice antes de que cambie nada.
:::

El equipo Owners conserva siempre al menos un miembro que se unió, para que un proyecto nunca pierda a su último propietario.

## Quitar a alguien del proyecto

En **Usuarios**, abra el menú de la fila de la persona, **⋯**, y haga clic en **Eliminar del proyecto**. O abra a la persona y elija **Eliminar del proyecto** en su menú lateral. Para quitar a varias personas a la vez, seleccione sus filas y elimine la selección: cada una se quita de la misma forma.

Si su rol solo quita personas de algunos equipos, como los suyos, **Eliminar del proyecto** queda bloqueado para alguien que también está en un equipo del que usted no puede quitarlo, y nombra los equipos que lo mantienen en el proyecto, los que usted puede ver. Quitar a varias personas a la vez lo deja fuera, y lo dice.

Cuando el inicio de sesión único o SCIM añade personas al proyecto por sí solo, alguien cuyo último equipo [bloquea un permiso](/docs/permissions/index#permitir-y-bloquear) no puede abandonarlo por su cuenta, porque volvería sin el bloqueo: tiene que sacarlo del equipo alguien que tenga ese permiso, como un Propietario del proyecto.

Quitar a alguien lo saca de cada equipo del proyecto. Pierde el acceso al instante, aunque tenga la sesión iniciada, se le quita de las programaciones de guardia y de las reglas de escalado, y deja de recibir las notificaciones del proyecto. Su cuenta de OneUptime no se elimina, y puede volver a invitarlo. [Usuarios, equipos y permisos](/docs/permissions/index#usuarios) enumera todo lo que se lleva salir de un proyecto.

## Otras formas de unirse

- **Inicio de sesión único.** Quien inicia sesión por primera vez con el proveedor de identidad del proyecto se une a los equipos que nombra el proveedor. Consulte [Roles y equipos para usuarios de SSO](/docs/identity/sso#roles-y-equipos-de-los-usuarios-de-sso).
- **SCIM.** Su proveedor de identidad crea a las personas y las añade a los equipos predeterminados de la conexión. Consulte [SCIM](/docs/identity/scim#cómo-se-aprovisiona-un-usuario-de-proyecto).
- **El Admin Dashboard.** En una instalación autoalojada, un administrador maestro puede añadir a alguien a un proyecto y aceptar la invitación por esa persona. Consulte [Usuarios, equipos y permisos](/docs/permissions/index#usuarios). Un administrador maestro también puede crear la cuenta de alguien en **Usuarios** con **Crear Usuario**: introduce un nombre y un correo, y OneUptime envía a esa dirección un enlace para elegir una contraseña, que funciona una vez, durante 7 días. Para establecer él mismo la contraseña, abre **Más campos**. Si el correo no se envía, se le muestra el enlace para que lo envíe él mismo.

## Solución de problemas

:::details "This person has already been invited to this team, or is a member of it"
Ya está en ese equipo, como miembro o con una invitación que no aceptó. Ábrala en **Usuarios** para ver sus equipos, o invítela a otro equipo. Si aún no se ha unido, **Reenviar invitación** en el menú de su fila le envía de nuevo el correo de invitación.
:::

:::details "You have reached the user limit for the free plan"
En OneUptime Cloud, un proyecto en el plan Free tiene espacio para una persona. Cambie el plan y vuelva a invitar. Consulte [Cambiar el plan](/docs/configuration/billing#cambiar-el-plan).
:::

:::details "Too many invitations were sent to this email address in the last hour"
Su proyecto puede enviar a una dirección 10 invitaciones por hora, a sus equipos y sus páginas de estado privadas en conjunto. Las invitaciones de otros proyectos no cuentan. Espere una hora y vuelva a invitar a la persona.
:::

:::details "This invitation cannot be sent right now"
OneUptime no envía a una dirección más de 50 invitaciones por hora desde todos los proyectos en conjunto, y esta superaría ese límite. No se creó nada. Vuelva a intentarlo dentro de una hora.
:::

:::details "You can remove this person from only some of their teams, so you can't remove them from the project"
Su rol solo quita personas de algunos equipos del proyecto, como los suyos, y esta persona también está en otros. Quítela de sus propios equipos en su página **Equipos**, o pida a un Propietario del proyecto o a un Administrador del proyecto que la quite del proyecto.
:::

:::details El correo de invitación no llegó, o su enlace caducó
La invitación no depende del correo. Pídale que se registre con la dirección invitada: OneUptime envía a esa dirección un enlace nuevo para terminar de crear la cuenta. Quien ya tiene una cuenta inicia sesión y encuentra la invitación esperándole.

Para ver si salió, abra la pestaña **Correo electrónico** de los **Registros de notificación** del proyecto: la fila de cada invitación dice si se envió, y por qué no. En un servidor autoalojado, un administrador maestro también encuentra cada correo que el servidor no pudo enviar en su [registro de correos](/docs/emails/email-providers#ver-lo-que-envió-el-servidor).

En un servidor autoalojado que aún no puede enviar correos electrónicos, registrarse tampoco puede enviarle un enlace nuevo por correo: en su lugar, le indica que pida su enlace de invitación. Cuando el administrador del servidor haya [configurado el correo](/docs/emails/smtp#abrir-el-formulario), registrarse funciona como se describe arriba. Hasta entonces, un administrador maestro puede enviarle un enlace nuevo, que funciona una vez, solo para esa dirección, durante 7 días: en **Usuarios**, abra el menú de la fila de la persona, **⋯**, y haga clic en **Obtener enlace de invitación**.
:::

:::details Una persona muestra Correo no enviado
El servicio de correo rechazó su último correo de invitación, así que no le llegó nada. Señale **Correo no enviado**, o tóquelo, para ver el motivo, tal como lo dice la pestaña **Correo electrónico** de los **Registros de notificación** del proyecto. Compruebe la dirección a la que invitó y, cuando el correo funcione, abra el menú de la fila de la persona en **Usuarios**, **⋯**, y haga clic en **Reenviar invitación**: vuelve a aparecer como **Invitación enviada** en cuanto sale. En un servidor autoalojado, el administrador del servidor puede enviarle su enlace de invitación en su lugar: un administrador maestro hace clic en **Obtener enlace de invitación** en el mismo menú.
:::

:::details Una persona muestra Correo rebotado
El servicio de correo envió su último correo de invitación, y su propio servidor de correo lo rechazó definitivamente, como hace con una dirección que no existe o un buzón cerrado. Señale **Correo rebotado**, o tóquelo, para ver la respuesta de ese servidor, tal como la dice la pestaña **Correo electrónico** de los **Registros de notificación** del proyecto. Compruebe la dirección a la que invitó y luego abra el menú de la fila de la persona en **Usuarios**, **⋯**, y haga clic en **Reenviar invitación**: vuelve a aparecer como **Invitación enviada** en cuanto sale. Si la dirección es incorrecta, haga clic en **Eliminar del proyecto** en el mismo menú e invite la dirección correcta.
:::

:::details Invitar usuario dice que los usuarios se gestionan con SCIM Push Groups
Su proveedor de identidad gestiona los equipos del proyecto. Invite o quite a las personas en el proveedor de identidad, o desactive Push Groups en **Ajustes del proyecto → Seguridad → SCIM** para gestionarlas aquí.
:::

## Próximos pasos

:::cards
- [Usuarios, equipos y permisos](/docs/permissions/index): Decidir qué puede hacer cada equipo.
- [Ajustes del proyecto](/docs/configuration/project-settings): Todo lo que se aplica al proyecto entero.
- [Su cuenta](/docs/introduction/your-account): Inicio de sesión, perfil y los proyectos a los que pertenece.
- [SCIM](/docs/identity/scim): Dejar que su proveedor de identidad gestione personas y equipos.
:::
