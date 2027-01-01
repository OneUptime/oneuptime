# Usuarios, equipos y permisos

Todo en OneUptime vive dentro de un **proyecto**. Quién puede hacer qué dentro de ese proyecto se reduce a tres cosas: los **usuarios** que hay en él, los **equipos** a los que pertenecen y los **permisos** concedidos a esos equipos.

> [!IMPORTANT]
> **Los usuarios nunca tienen permisos directamente.** El acceso de un usuario es la unión de los permisos de todos los equipos a los que pertenece en ese proyecto. Si quiere cambiar lo que alguien puede hacer, cambie su pertenencia a un equipo o cambie los permisos de ese equipo.

Los **propietarios** son otra idea. Un propietario es quien se responsabiliza de un recurso concreto: un monitor, un incidente, un panel. A los propietarios se les notifica sobre sus recursos, y los permisos pueden acotarse opcionalmente a «solo lo que me pertenece».

## Cómo funciona el acceso

```mermaid title="Cómo obtienen acceso una persona y una clave de API"
flowchart TB
    User["Un usuario<br/>(una cuenta)"]
    subgraph Project["Un proyecto"]
        direction TB
        Key["Una clave<br/>de API"]
        Team["Equipo"]
        Allow["Permisos<br/>concedidos,<br/>cada uno con<br/>un alcance:<br/>Todos, Propios<br/>o Etiquetas"]
        Block["Permisos<br/>bloqueados,<br/>que siempre ganan"]
        KeyRules["Los permisos<br/>concedidos y<br/>bloqueados de<br/>la propia clave"]
        Resources["Monitores,<br/>incidentes,<br/>páginas de<br/>estado y más"]
    end
    User -->|"miembro de"| Team
    Team --> Allow
    Team --> Block
    Key --> KeyRules
    Allow -->|"alcanzan"| Resources
    KeyRules -->|"alcanzan"| Resources
    Block -.->|"quitan"| Resources
    Allow ~~~ Block
```

| Concepto | Qué es |
| --- | --- |
| Usuario | Una sola cuenta de OneUptime. Un inicio de sesión, cualquier número de proyectos. |
| Proyecto | El límite del inquilino. Monitores, incidentes, equipos y datos pertenecen a exactamente un proyecto. |
| Equipo | Un grupo con nombre dentro de un proyecto que lleva permisos. |
| Miembro de equipo | Un usuario al que se ha invitado a un equipo y que ha aceptado. |
| Permiso | Una capacidad concreta, p. ej. `CreateProjectMonitor`, o un rol que agrupa muchas, p. ej. `MonitorAdmin`. |
| Rol personalizado | Un conjunto de permisos al que pone nombre una vez y que da a equipos y claves de API. |
| Alcance | Hasta dónde llega un permiso concedido: todos los recursos, solo los propios o solo los etiquetados. |
| Propietario | Un usuario o equipo marcado como responsable de un recurso concreto. |
| Etiqueta | Una marca que pone en los recursos, usada para restringir permisos y para organizar. |

## Usuarios

Una cuenta de usuario es global a la instancia de OneUptime: el mismo inicio de sesión funciona en todos los proyectos a los que se le haya invitado.

Un usuario está «en» un proyecto cuando es miembro de **al menos un equipo** de ese proyecto. No hay un paso separado de «añadir usuario al proyecto»: invitar a alguien a un proyecto es invitarlo a un equipo.

:::steps
1. Abra **Usuarios** desde el menú **Productos**, en **Ajustes**, y haga clic en **Invitar usuario**. La lista muestra a todas las personas del proyecto y su estado de invitación.
2. Escriba su **Correo electrónico**. A quien aún no tiene una cuenta de OneUptime se le pide también un **Nombre**.
3. Elija su **Equipo**, que decide lo que puede hacer, y haga clic en **Invitar**.
4. La persona acepta desde la campana de arriba a la derecha, en **Invitaciones del proyecto**, y desde entonces forma parte del proyecto.
:::

- Las invitaciones crean un miembro de equipo pendiente. El usuario solo cuenta como miembro del proyecto —y solo obtiene algún permiso— **después de aceptar la invitación.** En un servidor autoalojado que [añade personas sin invitación](/docs/permissions/inviting-people#añadir-personas-sin-invitación), cuenta como tal al instante.
- **Invitar usuario** empieza en el equipo de miembros del proyecto: el equipo que tiene `ProjectMember` para todo el proyecto, que es **Members** salvo que lo haya renombrado. Elija otro equipo para dar a la persona más o menos acceso. No hay nada elegido cuando usted no podría invitar a ese equipo —invitar a alguien le transmite los permisos del equipo, y solo puede transmitir permisos que usted tiene— o cuando el proyecto no tiene un equipo así. El panel de administración empieza en el mismo equipo siempre que un administrador de la instancia añade a alguien a un proyecto: **Invitar usuario** en un proyecto, **Añadir al proyecto** en un usuario y en varios usuarios a la vez, y los proyectos asociados a un [proveedor de SSO global](/docs/identity/global-sso).
- Quitar a un usuario de todos los equipos de un proyecto le retira el acceso a ese proyecto, desde su siguiente petición, incluso mientras tiene la sesión iniciada. Su cuenta y sus otros proyectos no se ven afectados. Se le quita de las programaciones de guardia, las reglas de escalado y las sustituciones del proyecto, de los roles de sus incidentes y episodios abiertos y de los propietarios de sus recursos; los incidentes resueltos conservan el registro de quién los tenía y los dirigió.
- En una instalación autoalojada, quitarle a alguien el acceso de administrador principal en el Admin Dashboard se lo retira desde su siguiente petición, incluso mientras tiene la sesión iniciada. Mantiene la sesión iniciada y conserva los proyectos de los que es miembro.
- Quien deja un proyecto deja de recibir sus notificaciones. Sus propios métodos, reglas y ajustes de notificación del proyecto se eliminan con su último equipo — correo, SMS, llamada, WhatsApp, Telegram, push, webhook, Slack y Microsoft Teams, su resumen por correo y el correo aún sin enviar, su número para llamadas entrantes y sus recordatorios de turno —, así que si vuelve a unirse empieza con los valores predeterminados. Lo que todavía lo nombra, como el usuario al que llama una regla de llamadas entrantes o un propietario que se conserva en un incidente resuelto, ya no lo notifica: no se envía nada en nombre de un proyecto a quien no es miembro, y una invitación pendiente todavía no es membresía. Esos lugares muestran **Ya no es miembro** junto a su nombre, para que pueda poner a otra persona. Quien está invitado y aún no ha aceptado muestra en su lugar **Invitación aún no aceptada**. Si una sustitución envía los avisos de alguien a una persona que ha dejado el proyecto, se avisa en su lugar a la persona a la que cubre. Dejar el proyecto también desconecta los clientes MCP que la persona conectó al proyecto, y su enlace personal al calendario de guardias muestra desde entonces un calendario vacío. En OneUptime Cloud, quien vuelve mediante el inicio de sesión único (SSO) del proyecto lo confirma de nuevo desde su correo.
- Si su proyecto exige SSO y un usuario aún no se ha autenticado con el proveedor de identidad, se le trata como usuario SSO no autorizado y no ve nada hasta que lo haga. Consulte [SSO](/docs/identity/sso).
- Con SCIM configurado, su proveedor de identidad puede crear, actualizar y eliminar usuarios y sus pertenencias a equipos automáticamente. Consulte [SCIM](/docs/identity/scim).

## Equipos

Los equipos son el camino por el que los permisos llegan a las personas. Todo proyecto nuevo empieza con tres:

| Equipo | Permiso que tiene | Editable |
| --- | --- | --- |
| Owners | `ProjectOwner` | No. Siempre tiene al menos un miembro. |
| Admin | `ProjectAdmin` | No |
| Members | `ProjectMember` | Sí: este es un punto de partida, cámbielo libremente |

Los equipos **Owners** y **Admin** están bloqueados a propósito: sus permisos no se pueden editar y los equipos no se pueden eliminar ni renombrar. Eso es lo que evita que un proyecto se quede accidentalmente sin acceso. El equipo Owners debe mantener siempre al menos un miembro.

`ProjectOwner` es el nivel de acceso más alto: facturación, eliminar el proyecto y todo lo que puede hacer un administrador. `ProjectAdmin` cubre todo excepto la facturación y la eliminación del proyecto.

Encender o apagar SMS, llamadas telefónicas, WhatsApp o Telegram para el proyecto cuenta como facturación, porque cada mensaje cuesta dinero. Solo `ProjectOwner`, el rol `BillingAdmin` (**Administrador de facturación**) y el permiso `ManageProjectBilling` (**Manage Billing**) pueden cambiar esos interruptores, en **Ajustes del proyecto > Notificaciones > Canales de notificación**; `ProjectAdmin` no puede.

Añadir fondos a los saldos prepagados del proyecto también cuenta como facturación. En OneUptime Cloud, los SMS, las llamadas telefónicas, WhatsApp y Telegram se pagan con el saldo de **Ajustes del proyecto > Notificaciones > Canales de notificación**, y la IA con los créditos de IA de **Ajustes del proyecto > IA > Créditos de IA**. Solo el Propietario del proyecto o alguien con **Manage Billing** puede añadirles fondos o cambiar su **Recarga automática**; un Administrador del proyecto no puede. Un mensaje sobre un saldo que se está agotando dice quién puede añadirle fondos, y solo esas personas tienen un botón **Añadir al saldo** que funciona o un enlace a la página.

Cree tantos equipos adicionales como quiera —«Guardia de Frontend», «Soporte», «Auditores de solo lectura»— y dé a cada uno los permisos que necesite. En OneUptime Cloud, crear un equipo y cambiar sus permisos requiere el plan Scale.

**Crear un equipo** pide un nombre y su **Acceso**, es decir, lo que pueden hacer los miembros del equipo:

| Acceso | Lo que pueden hacer los miembros del equipo |
| --- | --- |
| Administrador del proyecto | Crear, cambiar y eliminar cualquier cosa del proyecto, incluidos sus ajustes. No la facturación, ni eliminar el proyecto. |
| Miembro del proyecto | Crear, cambiar y eliminar monitores, incidentes, páginas de estado y los demás recursos del proyecto. |
| Visor | Leer todo en el proyecto y no cambiar nada. |
| Elegir los permisos más tarde | Nada todavía. Elegido de inicio. |

:::steps
1. Abra **Equipos** desde el menú **Productos**, en **Ajustes**, y haga clic en **Crear equipo**.
2. Escriba el **Nombre** del equipo y elija su **Acceso**. Se rechaza un nombre que ya tenga otro equipo del proyecto, sin importar mayúsculas, minúsculas ni espacios, para que todo selector de equipos los distinga. La descripción está en **Más campos**.
3. Cree el equipo. Un equipo con un rol se abre en su página **Miembros**, listo para invitar a personas; con **Elegir los permisos más tarde** se abre en su página **Permisos**, donde añade un rol más estrecho como `IncidentMember`, o permisos sueltos.
:::

El rol que elija pasa a ser el primer permiso del equipo, para todos los recursos del proyecto, en cuanto el equipo existe, exactamente como si lo hubiera añadido con **Añadir rol** en la página Permisos del equipo. Solo se le ofrecen los roles que usted mismo tiene, porque todos los que invite al equipo reciben sus permisos, y a quien puede crear equipos pero no cambiar lo que pueden hacer no se le pregunta. Si el rol no se puede añadir, el equipo se crea igualmente y un aviso sobre la lista enlaza a él.

Dónde encontrarlo: abra un equipo desde **Equipos** para llegar a **Miembros** y **Permisos**; sus roles personalizados y **Bloquear permisos** están en **Más ajustes**, al final de la página Permisos, cuyo encabezado plegado muestra cuántos de cada uno tiene el equipo. La lista **Equipos** marca con **Mismo nombre que otro equipo** un equipo que tiene el mismo nombre que otro equipo, de cuando los nombres no tenían que ser distintos, e indica cuántos hay: compare sus miembros y luego cambie el nombre de uno con **Cambiar nombre** en su fila.

La página de un equipo tiene una tarjeta **Usado por**: las políticas de guardia cuyas reglas de escalado avisan al equipo, y todo lo que posee, desde monitores y páginas de estado hasta SLO, paneles, infraestructura e incidentes. Eliminar un equipo, en su página o desde la lista, lo dice primero: sus políticas dejan de avisar a sus miembros y deja de poseerlos. Lo que no puedes abrir se cuenta, pero no se nombra.

## Permisos

Un permiso es una capacidad concreta. Hay dos formas de repartirlos, y ambas están en la pestaña **Permisos** del equipo.

### Roles

Un rol agrupa toda un área del producto en uno de tres niveles:

- **Admin** — lo que hace el Member, más la configuración propia del área, como las severidades y los estados de incidentes y alertas, los estados de los monitores y los estados de mantenimiento.
- **Member** — el trabajo diario: crear, cambiar y eliminar los recursos del área, con sus notas, propietarios y plantillas. En las páginas de estado y las guardias, el Member hace todo lo que hace el Admin.
- **Viewer** — solo lectura.

`MonitorAdmin`, `IncidentMember`, `StatusPageViewer`, etc. Los roles son lo que se necesita casi siempre: siguen siendo correctos a medida que OneUptime añade funciones, porque una nueva tabla relacionada con los monitores se añade a los roles de monitor existentes en lugar de requerir una nueva concesión suya.

**Añadir rol** pregunta primero hasta dónde llega el rol. **Todo el proyecto** muestra los cuatro roles que alcanzan todo el proyecto —Propietario del proyecto, Administrador del proyecto, Miembro del proyecto y Visor—, cada uno con una línea sobre para qué sirve. **Un área** muestra las áreas, cada una con el icono de su producto: elige una y luego su nivel. **Buscar roles** encuentra cualquier rol por su nombre, su área o lo que hace.

Los flujos de trabajo y los runbooks son la excepción. Ambos ejecutan código en su proyecto —un flujo de trabajo sus pasos, un runbook sus scripts en sus Runners—, así que `WorkflowMember` abre los flujos de trabajo y sus ejecuciones y los ejecuta a mano, y `RunbookMember` abre los runbooks y sus ejecuciones y los ejecuta: inicia una ejecución, completa u omite sus pasos y la cancela. Ninguno de los dos crea, cambia ni elimina lo que ejecuta; `WorkflowAdmin` y `RunbookAdmin` los construyen. Un rol solo ejecuta los runbooks que alcanza su alcance, así que un `RunbookMember` limitado a algunas etiquetas ejecuta los runbooks que las llevan. Consulte [Permisos de los flujos de trabajo](/docs/workflows/configuration#permisos) y [Permisos de los runbooks](/docs/runbooks/configuration#permisos).

Las reglas de un área (reglas de etiquetas, de propietarios, de guardia, de agrupación y de recordatorio), los campos personalizados, los SLA y los secretos son configuración del proyecto: requieren `ProjectAdmin`, tenga quien tenga el rol del área. Lo mismo ocurre con las claves de API, los equipos y sus permisos, las etiquetas, el SSO y los dominios: los roles Settings se ocupan de los servicios, sondas, infraestructura e integraciones del proyecto, no de quién puede hacer qué.

La facturación tiene tres roles propios. `BillingViewer` lee la facturación del proyecto —el plan y la suscripción, las facturas, el uso, los saldos, los créditos de IA, los métodos de pago y los datos de contacto de facturación— y no cambia nada. `BillingMember` además descarga facturas y cambia los datos de contacto de facturación. `BillingAdmin` hace lo que hace `BillingMember` y enciende y apaga SMS, llamadas telefónicas, WhatsApp y Telegram. Cambiar el plan, los métodos de pago o los saldos, y pagar facturas, requiere `ProjectOwner` o **Manage Billing**; en las páginas de facturación esos botones están bloqueados para todos los demás e indican quién puede usarlos.

Los {{PERMISSION_ROLE_COUNT}} roles aparecen en la [Referencia de permisos](/docs/permissions/reference).

### Niveles de producto

Un nivel de producto da a un equipo un solo producto, en un solo nivel, y nada más del proyecto: `CloudAdmin`, `NetworkViewer`, `HostMember`. Cada nivel hace sobre los registros propios del producto lo que un rol de todo el proyecto hace sobre todos los registros:

- **Visor** lee allí lo que lee el rol Visor y no cambia nada.
- **Miembro** además crea, cambia y elimina los registros del producto, como hace un Miembro del proyecto.
- **Administrador** además hace allí lo que hace un Administrador del proyecto: los ajustes del producto, sus conexiones y credenciales, y sus reglas de etiquetas y de propietarios.

Un nivel nunca alcanza otro producto, ni los ajustes, los equipos, los miembros, las claves de API, el SSO o la facturación del proyecto.

:::steps
1. Abra la página **Permisos** del equipo.
2. En **Acceso a productos**, elija un nivel para cada producto con el que trabaja el equipo. Vacíe el nivel de un producto para quitarle ese producto al equipo.
:::

- **Los Monitores, los Incidentes y las demás áreas con roles propios** se dan con **Añadir rol**, en **Un área**. Lo mismo ocurre con los roles de Telemetry, para Registros, Métricas, Trazas, Perfiles y Excepciones, y con los roles Security.
- **IA / LLM, Inventario y Formularios** solo tienen un nivel Visor y un nivel Administrador, porque un Miembro del proyecto no cambia nada en ellos.
- **Un nivel es un permiso como cualquier otro.** Puede limitarlo a algunas etiquetas o a los registros propios en la tabla de permisos, bloquearlo, ponerlo en un rol personalizado o darlo a una clave de API. Como con todo permiso, solo puede dar un nivel si usted mismo lo tiene, a menos que sea Propietario del proyecto. Si un bloqueo le quita parte de un nivel, tampoco puede dar ese nivel; un Propietario del proyecto sí puede, pero no a una clave de API. Un flujo de trabajo actúa como Administrador del proyecto, salvo que su [Ejecutar como](/docs/workflows/configuration#ejecutar-como) indique otra cosa, así que lo mismo vale para todo lo que permite construir flujos de trabajo en todo el proyecto, como Miembro del proyecto o `WorkflowAdmin`, si un bloqueo le quita parte de Administrador del proyecto.
- **Un nivel lee los registros del producto, no su telemetría.** Un equipo con `HostViewer` ve los hosts del proyecto, y para sus gráficos necesita también `TelemetryViewer`.
- **Los estados del monitor y las sondas son de todo el proyecto.** Cada miembro lee cómo se llama un estado, igual que lee las etiquetas. Quien puede configurar algo para lo que trabaja una sonda, como un dispositivo de red, un vCenter o una base de datos, elige para ello una de las sondas del proyecto.

### Permisos granulares

Cada capacidad individual también se puede asignar por separado: `CreateProjectMonitor`, `ReadProjectIncident`, `DeleteProjectStatusPage` y {{PERMISSION_TOTAL_COUNT}} más. Úselos cuando un rol sea demasiado amplio y necesite conceder exactamente una cosa.

Un permiso para cambiar o eliminar algo solo alcanza lo que usted también puede leer, así que conceda con él el permiso de lectura correspondiente: `EditProjectIncident` no cambia ningún incidente sin `ReadProjectIncident`. Un registro que se lee a través de otro, como la nota de un incidente, necesita además un permiso para leer ese otro registro: `ReadIncidentInternalNote` no alcanza ninguna nota sin un permiso para leer incidentes, y `CreateIncidentInternalNote` añade una nota solo a un incidente que usted puede leer. Los roles ya incluyen ambos.

Estas son también las claves que usa al crear claves de API, y las que esperan la API y el proveedor de Terraform.

La lista completa está en la [Referencia de permisos](/docs/permissions/reference).

### Roles personalizados

Un rol personalizado es un conjunto de permisos al que pone nombre una vez y que da a equipos y claves de API: por ejemplo, una «Respuesta a incidentes» formada por `IncidentMember`, `AlertMember` y `OnCallViewer`, o un «Líder de equipo». Cada equipo y cada clave a los que se lo da reciben los mismos permisos, y usted los cambia para todos en un solo lugar. En OneUptime Cloud, los roles personalizados requieren el plan Scale, como cambiar los permisos de un equipo. En instalaciones autoalojadas forman parte de la Enterprise Edition: en la Community Edition, los roles que sus equipos y claves de API ya tienen siguen aplicándose, y se pueden quitar de un equipo o una clave o eliminar, pero no crear ni cambiar.

:::steps
1. Abra **Equipos** en el menú **Productos**, en **Ajustes**. Despliegue **Ajustes** en el menú lateral, elija **Roles** y haga clic en **Crear Rol personalizado**.
2. Escriba su **Nombre** y elija en **Permisos** los roles predefinidos que agrupa, para cada recurso del proyecto. La descripción está en **Más campos**.
3. Cree el rol. Se abre en su página, donde **Añadir rol** añade otro rol predefinido y **Añadir permiso** (en el menú **⋯** de la tarjeta) un permiso suelto, cada uno con un alcance y etiquetas, como en un equipo.
4. Haga clic en **Dar a un equipo** en **Equipos con este rol**, o en **Dar a una clave de API** en **Claves de API con este rol**. La página **Permisos** de un equipo y la página de una clave de API también tienen **Añadir rol personalizado**, en **Más ajustes**, y **Crear equipo** y **Crear Clave de API** ofrecen en **Acceso** los roles personalizados que usted podría dar.
:::

- Los miembros de un equipo reciben cada permiso de sus roles personalizados, con el mismo alcance y las mismas etiquetas, exactamente como si el equipo los tuviera. Un bloqueo en el equipo sigue ganando.
- Un rol sigue vinculado a los equipos y las claves de API que lo tienen: un cambio en él les llega a todos al instante, y la página del rol dice cuántos equipos, personas y claves son. También llega a los flujos de trabajo que se ejecutan con él, que la página del rol enumera en **Flujos de trabajo que se ejecutan como este rol**. **Eliminar** quita el rol a un equipo o a una clave. Eliminar el propio rol quita sus permisos a cada equipo y cada clave que lo tiene; conservan todo lo demás que tienen. Los flujos de trabajo que se ejecutan con el rol se detendrían, así que su eliminación los enumera y pregunta con qué se ejecutan a partir de ahora: los permisos predeterminados u otro rol que usted podría dar a un equipo. Quien no puede editar flujos de trabajo no puede eliminarlo hasta que se cambien.
- Solo puede poner en un rol, y dar como rol a un equipo o a una clave de API, lo que podría darle directamente: un rol con un permiso que usted no tiene con el mismo alcance o uno más amplio, o del que un bloqueo le quita una parte, se rechaza, y el rechazo nombra el permiso y el bloqueo. Un rol nunca contiene `ProjectOwner`, y **Owners** y **Admin** nunca reciben uno.
- La página **Permisos** de un equipo y la página de una clave de API listan sus roles personalizados en **Más ajustes**, después de sus propios permisos; su encabezado plegado dice cuántos tienen. Lo que da un rol se cambia en la página del rol, no en la del equipo ni en la de la clave.
- Una clave de API recibe cada permiso de sus roles personalizados, con las mismas etiquetas, como si la clave los tuviera, y un bloqueo en la clave sigue ganando. Un permiso que el rol limita a lo que alguien posee no le da nada a una clave: una clave no posee nada.
- Los roles predefinidos aparecen en **Roles predefinidos**, al final de la página **Roles**.

### Permitir y bloquear

Cada equipo tiene dos listas:

- **Permisos** (permitir) — lo que este equipo puede hacer.
- **Bloquear permisos** — lo que este equipo nunca puede hacer, sin importar ninguna entrada de permitir.

Ambas están en la página **Permisos** del equipo. Pocos equipos necesitan un bloqueo, así que los permisos bloqueados están plegados en **Más ajustes**, al final de la página.

> [!WARNING]
> **El bloqueo siempre gana.** Una entrada de bloqueo sin etiquetas retira esa capacidad por completo al equipo. Una entrada de bloqueo con etiquetas la retira solo para los recursos que lleven esas etiquetas: útil para «este equipo puede editar monitores, salvo los etiquetados como Production». Una ejecución de un runbook no lleva etiquetas, así que para iniciar ejecuciones y hacerlas avanzar cuentan las etiquetas del runbook.

Un permiso no puede llevar etiquetas de restricción en ambas listas a la vez; OneUptime rechaza la segunda con una explicación.

Los permisos concedidos a un usuario se suman entre todos sus equipos, pero un bloqueo se aplica a todo lo que hace el usuario: un bloqueo sin etiquetas en un equipo retira la capacidad aunque otro equipo la conceda, y una entrada de bloqueo nunca concede nada. Si alguien tiene menos acceso del que espera, busque un bloqueo en cada uno de sus equipos; si tiene más, busque un permiso concedido en cada uno.

### Cambiar un estado

Un incidente, una alerta, un episodio de alertas o de incidentes y un evento de mantenimiento cambian de estado, y un monitor cambia de estado, con una fila nueva en su línea de tiempo de estados. **Reconocer**, **Resolver**, **Cambiar estado**, la página **Cronología de estados**, la API y los flujos de trabajo añaden todos una. Añadirla requiere el permiso de creación de esa línea de tiempo, junto con un permiso para leer el registro que cambia:

| Para cambiar el estado de | Se necesita |
| --- | --- |
| Un incidente | **Create Incident State Timeline** |
| Una alerta | **Create Alert State Timeline** |
| Un episodio de alertas | **Create Alert Episode State Timeline** |
| Un episodio de incidentes | **Create Incident Episode State Timeline** |
| Un evento de mantenimiento | **Create Scheduled Maintenance State Timeline** |
| Un monitor (su estado) | **Create Monitor Status Timeline** |

Después, el registro recibe el nuevo estado de la propia OneUptime, con lo que lo acompaña, como cuándo se resolvió un episodio o cuándo un evento de mantenimiento vuelve a avisar a sus suscriptores. Así que un cambio no requiere además un permiso para editar el registro: un rol personalizado con **Create Incident State Timeline** pero sin **Edit Incident** cambia el estado de un incidente. Para impedir que un equipo cambie estados, bloquee el permiso de creación de la línea de tiempo; un bloqueo de **Edit Incident** no afecta a los cambios de estado. Las etiquetas, los propietarios y los registros privados acotan el permiso de creación de la línea de tiempo como acotan cualquier otro, a través del registro cuyo estado cambia: consulte las reglas de alcance más abajo.

Solo el estado se escribe por usted. Una nota publicada con un cambio se publica en su nombre y requiere el permiso propio de la nota, como se describe en [Avisar a los suscriptores de la página de estado de un cambio de estado](/docs/incidents/states-and-severities#avisar-a-los-suscriptores-de-la-página-de-estado-de-un-cambio-de-estado). Reconocer las alertas de un incidente mientras lo declara requiere lo mismo que reconocer cada una en su propia página: **Create Alert State Timeline**, acotado a través de cada alerta, y no **Edit Alert**. Consulte [Reconocer las alertas al declarar](/docs/incidents/linked-alerts#reconocer-las-alertas-al-declarar).

## Alcance: hasta dónde llega un permiso concedido

Todo permiso concedido lleva un alcance: al añadirlo, **Alcance** está en **Más campos** y empieza en la primera de estas opciones:

| Alcance | Significado |
| --- | --- |
| Todos los recursos del proyecto | El valor predeterminado y lo que la mayoría de los equipos necesita. El permiso se aplica a todos los recursos que coincidan. |
| Solo los recursos que les pertenecen | El permiso solo se aplica a los recursos que pertenecen a la persona que actúa o al equipo al que se le da, no a los recursos que solo pertenecen a otro de sus equipos. |
| Solo los recursos con ciertas etiquetas | El permiso solo se aplica a los recursos que llevan al menos una de las etiquetas elegidas. |

A un rol se le ofrecen las tres respuestas. A un permiso individual, añadido con **Añadir permiso**, se le ofrece un alcance dondequiera que uno lo acote, con solo las respuestas que lo acotan: **Create Workflow** puede limitarse a los flujos de trabajo que pertenecen a un equipo, o a algunas etiquetas, igual que **Edit Workflow**, mientras que un permiso sobre algo que todos comparten, como **Create Label**, no ofrece alcance, porque ninguno lo acotaría. El permiso individual de una clave de API admite etiquetas dondequiera que las etiquetas lo acoten. Un bloqueo nunca se limita a los recursos propios: retira un permiso en todas partes o, con etiquetas, de los recursos que las llevan.

**Propios** es la forma más sencilla de montar un modelo de «cada uno cuida de sus propios servicios»: dé a un equipo `MonitorAdmin` con alcance Propios y haga a ese equipo propietario de los monitores de los que se encarga. Acota todos los recursos que pueden tener propietarios —monitores, incidentes, paneles, servicios, grupos de monitores, programaciones de guardia y similares— y lo que les pertenece, como las capas de una programación. Las sondas, los Runners, los agentes de IA, las programaciones de guardia, los sitios de red y las plantillas de incidentes y de mantenimiento son aquello con lo que se configuran otros recursos, así que un permiso con alcance Propios sigue leyéndolos todos y puede elegir cualquiera de ellos; solo cambia y elimina los que usted o sus equipos poseen. La clave de un Runner, que permite a quien la tenga actuar como ese Runner, solo se muestra en los Runners que usted o sus equipos poseen. La configuración del proyecto (estados de incidentes, etiquetas) no tiene propietario, así que un rol con alcance Propios se comporta ahí con normalidad. Las páginas propias de Data Observability también respetan su alcance: la **Vista general**, **Problemas** y el número junto a **Vista general** cuentan y listan solo las tablas, comprobaciones y canalizaciones que puede leer, y una acción sobre una tabla o comprobación, como **Ejecutar ahora**, llega solo a una que puede leer o cambiar.

El permiso con alcance Propios de cada equipo alcanza lo que pertenece a ese equipo, no lo que pertenece a los demás equipos de la persona. Alguien que está en dos equipos, uno con `IncidentMember` con alcance Propios y otro con `Viewer` con alcance Propios, cambia los incidentes que pertenecen al primer equipo y los suyos propios, y solo ve los incidentes que pertenecen al segundo equipo. Un permiso con alcance Propios también añade propietarios solo a los recursos que pertenecen a la persona o al equipo al que se le da, así que no se puede hacer al primer equipo propietario de los incidentes del segundo para eludirlo. El permiso con alcance Propios de un rol personalizado alcanza lo que pertenece a cada equipo al que se da el rol.

**Etiquetas** es la versión más manual de la misma idea: marque los recursos y luego conceda permisos restringidos a esas marcas.

Un dato que solo leen quienes pueden cambiar un recurso, como las claves secretas de un monitor, la clave de un Runner, la URL de webhook de un flujo de trabajo o las credenciales SNMP de un dispositivo de red, también sigue las etiquetas. Con `Viewer` en todo el proyecto y `ProjectMember` limitado a la etiqueta Production, abre todos los monitores y solo ve las claves secretas de los monitores con la etiqueta Production. Un filtro por ese dato solo llega a los recursos en los que puede verlo, y ordenar por él se rechaza: una lista no ofrece ordenar por él, y el (i) junto a su nombre explica por qué. En un formulario de edición, un dato así que no puede ver en este recurso aparece vacío, y dejarlo vacío conserva lo que está guardado. Lo mismo ocurre cuando OneUptime lista recursos de todos sus proyectos, cada proyecto según sus permisos en él, y cuando un dato se lee a través de otro recurso, como el informe que una sonda guarda de su receptor de traps SNMP y que muestra la **Vista general** de un dispositivo de red: solo lo ve donde llega su permiso para leerlo.

**Un dato de un recurso que se muestra en otro sigue los permisos del primero.** La sensibilidad, la exposición y la puntuación de riesgo de un almacén de datos, que muestran sus tablas, problemas, hallazgos, accesos y escaneos, solo se leen donde usted puede leerlas en el propio almacén: con un permiso restringido a algunas etiquetas, en los almacenes que llevan una de ellas; con alcance Propios, en los almacenes que usted o sus equipos poseen; y nunca en un almacén que lleva una etiqueta que un bloqueo retira. Lo mismo vale para cada dato de este tipo, como los recuentos de un escaneo en los hallazgos que comprobó, el ID de una cuenta en la nube en sus almacenes de datos y el estado de una ejecución de playbook en los bloqueos que hizo, que usted solo lee cuando puede leer el caso de seguridad para el que se ejecutó. En otros lugares el dato queda vacío, y nunca se muestra como algo que no es. Filtrar una lista por un dato así, como las tablas por la puntuación de riesgo de su almacén, solo encuentra los recursos donde usted puede leerlo, y ordenar por él se rechaza mientras la lista contenga uno donde no puede.

**El Dashboard bloquea lo que su permiso no alcanza, y dice por qué.** En un recurso fuera de su alcance, **Editar** y **Eliminar** están bloqueados e indican a qué etiquetas está limitado su permiso, que está limitado a los recursos que usted o sus equipos poseen, o ambas cosas. Lo mismo ocurre con lo que pertenece al recurso, como sus propietarios: en un monitor fuera de las etiquetas de su permiso, o en uno que no poseen ni usted ni sus equipos cuando su permiso tiene alcance Propios, **Añadir propietario** está bloqueado y no se pueden eliminar propietarios. Lo que pertenece a un monitor pero también nombra otro recurso con etiquetas propias, como las sondas que lo comprueban, o los monitores de una página de estado, se bloquea por las etiquetas de ambos: un permiso restringido a etiquetas lo alcanza a través de cualquiera de los dos, y un bloqueo con etiquetas lo retira a través de cualquiera de los dos. Así, **Eliminar** en una sonda está bloqueado cuando ni el monitor ni la sonda llevan una etiqueta a la que su permiso esté restringido, y lo indica, y cuando cualquiera de los dos lleva una etiqueta que un bloqueo retira, e indica cuál. Añadir una se decide cuando usted guarda, porque la sonda se elige en el formulario, y lo mismo ocurre con una fila que nombra un recurso que usted no puede leer. Para saber si usted es propietario de un recurso, la página del recurso pregunta una vez a OneUptime quién es su propietario, y ofrece los botones que dependen de la respuesta en cuanto llega; una lista pregunta una vez por las filas que hay en pantalla. Las listas bloquean cada fila de la misma manera, y eliminar varias filas a la vez deja fuera las que no puede eliminar, indicando por qué.

**Actuar sobre todo el proyecto requiere un permiso que lo alcance.** **Ejecutar ahora** de una regla aplica la regla a cada recurso del proyecto, y las reglas de asignación de sitio, de etiqueta de dispositivo y de importación automática de una red a cada dispositivo de red o escaneo, así que requiere permisos con alcance sobre todos los recursos del proyecto: un permiso restringido a etiquetas o a recursos propios no basta, y un bloqueo con etiquetas sobre los recursos que cambia una ejecución rechaza la ejecución, porque también cambiaría los recursos que llevan esas etiquetas. Una sustitución global de usuario se aplica a todas las políticas de guardia, así que añadirla o eliminarla requiere del mismo modo el permiso de sustituciones con alcance sobre todos los recursos del proyecto; un equipo con alcance sobre lo que le pertenece, o sobre algunas etiquetas, añade sustituciones en esas programaciones y políticas. Consulte [Quién puede añadir sustituciones](/docs/on-call/user-overrides#quién-puede-añadir-sustituciones). Un calendario de festivos lo comparte todo el proyecto, así que crear, editar o eliminar uno, o un festivo suyo, requiere también el permiso de programaciones de guardia con alcance sobre todos los recursos del proyecto; un equipo con un alcance menor sigue eligiendo un calendario para las capas de sus propias programaciones. Consulte [Festivos](/docs/on-call/schedules#festivos).

Algunos roles son de proyecto completo por definición y no ofrecen alcance alguno, porque acotarlos no significaría nada: «Administrador de facturación, pero solo para la facturación que me pertenece» no describe nada:

{{PERMISSION_SCOPE_EXEMPT_ROLES}}

## Propietarios

Un propietario es un usuario o un equipo asociado a un recurso concreto. La mayoría de los recursos que representan algo que usted opera —monitores, incidentes, alertas, eventos de mantenimiento, políticas de guardia, paneles, servicios, páginas de estado, flujos de trabajo, runbooks y SLO— tienen una pestaña **Propietarios**.

Los propietarios cumplen dos funciones:

1. **Notificación.** Los propietarios son a quienes OneUptime avisa cuando le pasa algo al recurso: un monitor cae, se crea un incidente, un SLO empieza a consumir su presupuesto de error.
2. **Acceso, cuando usted lo pide.** La propiedad es contra lo que se resuelve el alcance de permisos `Owned` (Propios). Un usuario encaja si es propietario personalmente, o si lo es alguno de los equipos a los que pertenece.

La propiedad por sí sola no concede nada. Ser propietario de un monitor no le permite editarlo salvo que algún equipo suyo tenga además un permiso sobre monitores. La propiedad acota el acceso; nunca lo amplía.

Quién es propietario de un recurso se lee a través del recurso. Los propietarios de un monitor o de cualquier otro recurso solo los lista, lee, añade y elimina alguien que puede leer ese recurso, y un permiso solo sobre los propietarios no alcanza a los propietarios de ningún recurso que usted no pueda leer. Añadir y eliminar propietarios también se ajusta al alcance del permiso que lo permite: con el alcance `Owned`, solo llega a los recursos de los que usted o uno de sus equipos ya son propietarios, por muchos más que pueda leer, así que poder leer un monitor no le permite hacerse su propietario. Un propietario se añade o se elimina, pero nunca se traslada a otro recurso.

### Propietarios de equipos

Un equipo también tiene propietarios: las personas y los equipos que se encargan de él. Se muestran en la página del equipo y en la lista de equipos, y se añaden y se quitan con **Edit Team**. Los equipos **Owners** y **Admin**, que vienen con cada proyecto, no tienen ninguno. Para añadir o quitar propietarios de varios equipos a la vez, selecciónalos en la lista de equipos y elige **Añadir propietario** o **Quitar propietario** en **Acciones masivas**; **Owners** y **Admin** se omiten.

Seis permisos de equipo se pueden limitar al alcance Propios: **Create Team**, **Edit Team**, **Delete Team**, **Invite New Members**, **Remove Team Members** y **Edit Team Permissions**. Con alcance Propios, cada uno alcanza solo los equipos que pertenecen a usted o al equipo al que se da, con sus miembros, permisos, roles personalizados y ajustes de cumplimiento. Quien crea un equipo con **Create Team** con alcance Propios se convierte en su primer propietario. La lectura de equipos nunca se acota: un equipo se elige en todas partes como propietario, como responsable de guardia y como destinatario, así que todos los que pueden leer equipos ven todos los equipos, quién está en ellos y qué pueden hacer.

Hay dos formas de dejar que las personas se encarguen de sus propios equipos. Haga que un equipo sea su propio propietario y dele **Invite New Members** y **Remove Team Members** con alcance Propios: sus miembros invitan entonces a personas al equipo y las quitan. O añada personas como propietarias de sus equipos y dé al equipo **Members** los mismos dos permisos con alcance Propios: cada persona se encarga entonces de los equipos que le pertenecen. Invitar a alguien le entrega los permisos del equipo, y solo puede entregar permisos que usted tiene: un miembro de un equipo tiene sus permisos a través de él, así que puede invitar a personas a ese equipo, salvo que un bloqueo le quite parte de esos permisos.

**Edit Team Permissions** con alcance Propios da permisos y roles personalizados solo a los equipos que alcanza, y solo allí los quita; como en todas partes, solo puede dar lo que usted mismo tiene y ningún bloqueo le quita. Nunca cambia un rol personalizado en sí: un rol personalizado se puede dar a cualquier equipo, así que cambiarlo requiere **Edit Team Permissions** para todo el proyecto.

## Etiquetas

Las etiquetas son marcas de todo el proyecto que pone en los recursos. Sirven para dos cosas: filtrar y agrupar en el panel, y restringir permisos como se describe arriba.

Una restricción por etiquetas se cumple si el recurso lleva **al menos una** de las etiquetas del permiso. Un recurso sin ninguna etiqueta no cumple ningún permiso restringido por etiquetas.

Un registro sin etiquetas propias, como la nota de un incidente, un anuncio de una página de estado o un insight de IA sobre un servicio o un host, lleva las etiquetas de los registros a los que pertenece o de los que trata. Un permiso restringido a etiquetas lo alcanza cuando uno de esos registros lleva una de las etiquetas del permiso, y un bloqueo con etiquetas lo quita cuando uno de ellos lleva una etiqueta bloqueada, para leer, cambiar y eliminar por igual. Un registro que no trata de ninguno de ellos, como un insight de IA sobre el proyecto en su conjunto, pertenece al proyecto: una restricción por etiquetas no lo acota y un bloqueo con etiquetas no lo quita. Las etiquetas de una página de estado eliminada se conservan en sus anuncios: un bloqueo con una de esas etiquetas los sigue quitando, incluso después de ponerlos en otras páginas. Un insight de IA que no dice de qué trata solo lo leen quienes pueden leer todos los insights.

Dónde encontrarlo: **Ajustes del proyecto > Básico > Etiquetas**. El color de una etiqueta nueva ya está elegido cuando se abre su formulario, uno que las etiquetas de la página aún no usan; elija otro si quiere. En OneUptime Cloud, crear y cambiar etiquetas requiere el plan Growth.

## Telemetría

Los logs, las trazas, las métricas, las excepciones, los perfiles y las reproducciones de sesión pertenecen al recurso que los envió: un servicio, un host, un clúster de Kubernetes, un monitor, una aplicación RUM y similares. Un permiso de telemetría lee hasta donde llega su alcance:

- **Todos los recursos** lee la telemetría de todos los recursos del proyecto.
- **Propios** lee la telemetría de los recursos que usted o uno de sus equipos poseen, y la telemetría que no nombra ningún recurso.
- **Etiquetas** lee la telemetría de los recursos que llevan una de las etiquetas del permiso.

Un bloqueo con etiquetas sobre un permiso de telemetría deja fuera la telemetría de los recursos que llevan esas etiquetas, tenga lo que tenga además. Esto vale dondequiera que se lea la telemetría: los exploradores y sus gráficos, filtros y listas de atributos, las exportaciones, las reproducciones de sesión y lo que el asistente de IA lee por usted. También vale después de eliminar un recurso, mientras se conserve su telemetría. Propios y Etiquetas ya no leen la telemetría de un recurso eliminado. La lista de nombres de métricas muestra las métricas que informa un servicio que usted puede leer, y las métricas que no informa ningún servicio, como las de hosts y clústeres. Si también puede leer la telemetría de otros tipos de recursos, como hosts o clústeres, muestra todos los nombres de métricas.

Eliminar telemetría se ciñe a los mismos recursos: una eliminación alcanza las filas de los recursos que alcanzan a la vez su permiso para leer la señal y su permiso para eliminarla, menos las que quita un bloqueo con etiquetas sobre cualquiera de los dos, y se hace en un proyecto a la vez.

Los logs de los monitores, el historial de SLO, los flujos de red y las asignaciones de costes de Kubernetes se leen igual, a través del monitor, el SLO, el dispositivo de red o el clúster al que pertenecen: Propios y Etiquetas alcanzan las filas de los registros que puede leer, y un bloqueo con etiquetas deja fuera las filas de los registros que llevan esas etiquetas. El registro de auditoría y los indicadores de inteligencia de amenazas los lee en todo el proyecto quien pueda leerlos.

## Claves de API

A las claves de API se les conceden permisos directamente, en la propia clave, o por los roles personalizados que se les dan: no pertenecen a equipos ni se ven afectadas por la pertenencia a ellos.

- Asigne los mismos permisos granulares, roles y roles personalizados que daría a un equipo.
- Las claves admiten **permisos bloqueados** y **restricciones por etiquetas**, igual que los equipos.
- Las claves **no** admiten el alcance Propios. La propiedad se resuelve contra un usuario, y una clave no es un usuario, así que conceda a las claves el acceso que necesiten de forma explícita. El permiso de un rol personalizado con el alcance Propios no le da nada a una clave.

**Crear una clave** pide un nombre y su **Acceso**:

| Acceso | Lo que puede hacer la clave |
| --- | --- |
| Administrador del proyecto | Crear, cambiar y eliminar cualquier cosa del proyecto, incluidos sus ajustes. No la facturación, ni eliminar el proyecto. |
| Miembro del proyecto | Crear, cambiar y eliminar monitores, incidentes, páginas de estado y los demás recursos del proyecto, como puede un miembro del proyecto. |
| Visor | Leer todo en el proyecto y no cambiar nada. |
| Un rol personalizado | Todo lo que permite el rol, excepto lo que limita a recursos que alguien posee. Aparece cuando su proyecto tiene uno que usted podría dar. |
| Elegir los permisos más tarde | Nada todavía. Elegido de inicio. |

:::steps
1. Abra **Ajustes del proyecto > Avanzado > Claves de API** y haga clic en **Crear Clave de API**. En OneUptime Cloud, las claves de API requieren el plan Growth.
2. Escriba el **Nombre** de la clave y elija su **Acceso**. La descripción y la fecha de caducidad están en **Más campos**; una clave caduca un año después del día en que se crea, salvo que elija otra fecha, y la sección plegada lo indica.
3. Cree la clave. OneUptime la muestra una sola vez, en un diálogo: cópiela allí. Después se abre su página.
:::

El rol que elija pasa a ser el primer permiso de la clave en cuanto la clave existe, exactamente como si lo hubiera añadido en la página de la clave. Solo se le ofrecen los roles que usted mismo tiene —una clave nunca puede recibir más de lo que tiene quien se la da—, y a quien puede crear claves pero no cambiar lo que pueden hacer no se le pregunta.

En la página de una clave, **Roles personalizados**, en **Más ajustes**, lista los roles personalizados de la clave en cuanto su proyecto tiene uno, y **Añadir rol personalizado** le da otro. **Añadir rol** añade un rol de la misma lista que ofrece la pestaña Permisos de un equipo, y **Añadir permiso** (en el menú **⋯** de la tarjeta) añade un permiso granular. **Bloquear permisos** está en **Más ajustes**, al final de la página, cuyo encabezado plegado muestra cuántos tiene la clave.

> [!TIP]
> Dé a cada integración su propia clave con el conjunto de permisos más estrecho que funcione, para poder revocar una sin afectar a las demás.

## Cómo decide OneUptime si una petición está permitida

Para un usuario que ha iniciado sesión, en orden:

```mermaid title="Cómo se decide una petición"
flowchart TB
    Request["Una petición"]
    Teams["Sus equipos en este proyecto<br/>(solo invitaciones aceptadas)"]
    Block{"¿Un bloqueo sin etiquetas<br/>sobre esta operación?"}
    Allow{"¿Un permiso<br/>que la permita?"}
    Scope["Acotar a su alcance:<br/>Todos, Propios o Etiquetas"]
    LabelBlocks["Dejar fuera los registros<br/>que quita un bloqueo con etiquetas"]
    Read["Limitar cambios y borrados<br/>a lo que puede leer"]
    Refused["Rechazada"]
    Allowed["Permitida, sobre los<br/>registros restantes"]
    Request --> Teams --> Block
    Block -->|"sí"| Refused
    Block -->|"no"| Allow
    Allow -->|"no"| Refused
    Allow -->|"sí"| Scope --> LabelBlocks --> Read --> Allowed
```

1. Encontrar los equipos a los que pertenece el usuario en este proyecto, contando solo invitaciones aceptadas. Una petición solo alcanza los registros de este proyecto: un registro de otro proyecto, nombrado por su id o en un filtro, se trata como si no existiera.
2. Reunir todas las filas de permisos de esos equipos —permitir y bloquear—, cada una con sus etiquetas y su alcance.
3. Comprobar primero la lista de bloqueo. Un bloqueo sin etiquetas sobre cualquier permiso que la tabla de destino acepte para esa operación rechaza la petición de inmediato, sea cual sea el equipo en que esté.
4. Comprobar la lista de permitidos. La petición necesita al menos un permiso que la tabla de destino acepte para esa operación. En un recurso operativo —un monitor, un incidente, un panel y similares— también cuenta el permiso **All Operational Resources** correspondiente (Create, Read, Edit o Delete), salvo que esté bloqueado.
5. Aplicar el alcance. Las concesiones con alcance Propios acotan la consulta a los recursos propios; las de etiquetas la acotan a las etiquetas que coincidan. Si cualquier otra concesión para la misma operación es más amplia, gana la más amplia. Una concesión con alcance Propios y una por etiquetas para la misma operación, por ejemplo en dos equipos, alcanzan sus recursos juntas: los recursos que llevan una de las etiquetas y los recursos que poseen usted o el equipo de la concesión Propios. Un registro sin etiquetas propias, como una nota de un incidente, cumple una concesión por etiquetas cuando uno de los registros a los que pertenece lleva una de sus etiquetas. Los registros que se leen a través de un registro así lo siguen: las notas de un caso de seguridad se alcanzan cuando el incidente que nombra el caso lleva una de las etiquetas de la concesión. Un permiso **All Operational Resources** restringido a etiquetas acota de la misma forma: alcanza los recursos operativos que llevan una de sus etiquetas, como lo haría el propio permiso del recurso restringido a esas etiquetas. Una creación se acota de la misma forma: un permiso para crear páginas de estado restringido a etiquetas crea solo páginas de estado que llevan una de sus etiquetas, y un permiso para crear notas de incidentes restringido a etiquetas añade notas solo a incidentes que llevan una, salvo que otro permiso para la creación alcance todo el proyecto; una creación fuera de ellas se rechaza con un mensaje que indica las etiquetas que permite. Un permiso para crear con el alcance Propios crea un recurso con propietarios propios, como un monitor o una página de estado, solo para una persona, que pasa a ser su propietaria, y una nota solo en un incidente del que usted o uno de sus equipos son propietarios. Un cambio de las etiquetas que lleva un registro se acota de la misma forma: con un permiso para cambiarlo restringido a etiquetas, el registro conserva al menos una de ellas, salvo que otro permiso para cambiarlo alcance todo el proyecto, y un cambio que quita la última se rechaza con un mensaje que nombra las etiquetas permitidas. Cuando su permiso para crear un tipo de registro solo alcanza lo que es suyo, usted pasa a ser propietario de lo que crea antes de que le ocurra cualquier otra cosa, y si no puede serlo, la creación se rechaza sin dejar nada atrás. Un incidente, una alerta o un episodio privado se restringe aún más: solo lo alcanzan los permisos de los equipos que son sus propietarios, además de todos los de una persona nombrada como su propietaria. Consulte [Incidentes, alertas y episodios privados](/docs/permissions/index#incidentes-alertas-y-episodios-privados).
6. Aplicar los bloqueos por etiquetas. Un bloqueo con etiquetas rechaza la petición si el recurso de destino lleva una de ellas. Un bloqueo con etiquetas sobre un permiso **All Operational Resources** retira los recursos que llevan esas etiquetas de lo que ese permiso concede. Cuando un registro no tiene etiquetas propias, como una nota de un incidente o un anuncio de una página de estado, un bloqueo con etiquetas lo deja fuera de las lecturas, los cambios y los borrados si un registro al que pertenece lleva una de esas etiquetas. Una lista de registros de todos sus proyectos a la vez, como los incidentes de su página de inicio, acota los registros de cada proyecto con sus bloqueos y concesiones en ese proyecto. Un bloqueo con etiquetas sobre un permiso para crear rechaza un registro nuevo que lleva una de sus etiquetas o, si no tiene etiquetas propias, que pertenece a un registro que lleva una. Un bloqueo con etiquetas sobre un permiso para cambiar le impide dar a un registro una de sus etiquetas o, si el registro no tiene etiquetas propias, apuntarlo a un registro que lleva una.
7. Limitar los cambios y los borrados a lo que puede leer. Un cambio o un borrado se acota con sus permisos de lectura además de con el permiso para el cambio: un registro que no puede leer —fuera de sus etiquetas o propietarios, o con una etiqueta que un bloqueo de lectura quita— no es uno que pueda cambiar o borrar, y un bloqueo sin etiquetas sobre la lectura de un tipo de registro quita también cambiarlo y borrarlo. Un registro que se lee a través de otro, como una nota de un incidente o un anuncio de una página de estado, solo se alcanza a través de un registro que puede leer: sin permiso para leer incidentes, un permiso sobre las notas no alcanza ninguna nota, un bloqueo con etiquetas sobre la lectura de incidentes deja fuera las notas de los incidentes que las llevan, y cuando su permiso para leer incidentes tiene el alcance Propios, un permiso sobre las notas alcanza solo las notas de los incidentes de los que usted o uno de sus equipos son propietarios. Un registro así también se crea solo bajo un registro que puede leer: una nota solo en un incidente que puede leer, y un anuncio solo en páginas de estado que puede leer, cada una de ellas; indicar uno que no puede leer se rechaza como si no existiera. Con un permiso que tiene el alcance Propios, un anuncio se pone solo en páginas de estado de las que usted o uno de sus equipos son propietarios, cada una de ellas. Con un permiso así, un enlace entre dos dispositivos de red o dos sitios necesita al menos un extremo del que usted o uno de sus equipos son propietarios. Un cambio sigue la misma regla: un registro que se mueve bajo otro, como un anuncio que se pone en otra página de estado, solo va bajo un registro que puede leer, y aquello bajo lo que ya está se queda como está. Los registros que una creación o un cambio enumera, como los monitores de un incidente o los servicios de una alerta, se atienen a su permiso para leerlos cuando tiene uno, y siempre a un bloqueo con etiquetas sobre su lectura: uno fuera de ellos se rechaza como si no existiera, mientras que uno que el registro ya enumera se mantiene. El único registro que una creación o un cambio nombra en un campo propio, como el monitor de una alerta o el monitor que muestra una página de estado, sigue la misma regla, y también los registros que rellena una plantilla, como los monitores y las páginas de estado que una plantilla de incidente añade a un incidente declarado a partir de ella; las sondas globales y los agentes de IA de OneUptime siguen abiertos a todos los proyectos. Un cambio o un borrado de un registro, indicado por su ID, que no alcanza nada se responde como si el registro no existiera (`404`) cuando no puede leerlo, y se rechaza cuando puede leerlo pero no cambiarlo. Una lectura de un registro por su ID responde `404` de la misma forma cuando el registro no existe o usted no puede leerlo.

Cada campo de un registro se lee con el permiso de lectura del propio registro: un permiso de otro tipo de registro nunca lo abre. Algunos campos son más restringidos a propósito. Los secretos solo los leen las personas que pueden editar o administrar el registro al que pertenecen, como las claves de solicitudes entrantes y de correo entrante de un monitor y la clave de su agente de servidor, o las claves de webhook y de correo entrante de un flujo de trabajo. Ver la grabación de una reproducción de sesión requiere **Watch Session Replays**, no solo **List Session Replays**. La telemetría se lee señal por señal: **Read Logs** lee los logs, **Read Traces** lee las trazas y **Read Metrics** lee las métricas, incluidos los gráficos de métricas.

Los campos siguen la misma regla. Un bloqueo sin etiquetas sobre el permiso de un campo retira ese campo, y en un recurso operativo el permiso **All Operational Resources** correspondiente abre cada campo que puede abrir cualquiera que pueda leer o modificar el registro, pero no un campo más restringido a propósito, como una clave secreta.

Una configuración que contiene credenciales solo la nombra quien puede leerla. Una creación o un cambio nombra un servidor SMTP, un proveedor de llamadas y SMS, credenciales SNMP, una conexión de videollamada, una clave de API o un servidor MCP externo —como el servidor SMTP con el que una página de estado envía correos— solo cuando usted puede leer ese tipo de configuración; una que no puede leer se rechaza como si no existiera, mientras que un registro conserva la que ya nombra. Buscar números para comprar en un proveedor de llamadas y SMS, o listar los números que posee, requiere la misma lectura. Un paso de flujo de trabajo actúa como Administrador del proyecto, pero nunca se le presta la lectura de una configuración que contiene credenciales: no nombra ninguna; tiene que hacerlo una persona que pueda leerlas.

La misma regla decide todo lo demás que pregunta si tiene un permiso: las acciones que no son una simple lectura o escritura —añadir crédito de SMS, llamadas o IA, pagar una factura o probar una regla de notificación— y los botones que muestra OneUptime. Un botón que no puede usar aparece bloqueado y dice por qué; cuando el motivo es un bloqueo en uno de sus equipos, nombra el permiso bloqueado.

Las actualizaciones en vivo siguen la misma regla. Cuando se crea, cambia o elimina un registro, OneUptime avisa a las páginas abiertas de las personas que pueden leer ese registro, y a nadie más. Lo que limita lo que puede leer limita también sus actualizaciones en vivo: etiquetas, propietarios, un bloqueo con etiquetas, un incidente privado o la conversación de IA de otra persona. Cuando un cambio le quita el acceso a un registro, por ejemplo al hacerlo privado, también se avisa a sus páginas abiertas para que dejen de mostrarlo. Un cambio en sus permisos, un bloqueo o dejar de ser administrador maestro llega a sus páginas abiertas de inmediato.

Las actualizaciones en vivo también terminan con el inicio de sesión que las abrió. Cerrar sesión, cambiar su contraseña o ser bloqueado detiene de inmediato las actualizaciones en vivo de sus páginas abiertas. Una página abierta renueva su inicio de sesión cada 15 minutos y retoma sus actualizaciones en vivo; cuando no puede renovarlo, le lleva a la página de inicio de sesión. Un proyecto que exige SSO solo envía actualizaciones en vivo a las páginas que iniciaron sesión con SSO, igual que con todo lo demás.

Todo usuario con sesión iniciada tiene además un pequeño conjunto de permisos automáticos que cubren cosas como leer su propio perfil y sus propias reglas de notificación. No son permisos de administración y no dan acceso a los datos de nadie más.

Los permisos resueltos se almacenan en caché por usuario y proyecto, y se refrescan cuando cambia la pertenencia a equipos o los permisos de equipo. Si cambia permisos y un usuario no ve el cambio de inmediato, pídale que recargue.

### Incidentes, alertas y episodios privados

Un incidente, una alerta o un episodio marcado como privado solo lo ven sus propietarios —las personas nombradas como sus propietarias y los miembros de sus equipos propietarios que han aceptado su invitación— y los Propietarios del proyecto y Administradores del proyecto.

Un registro así solo se cambia con los permisos de los equipos que son sus propietarios y de las personas nombradas como sus propietarias. Quien está nombrado como propietario actúa sobre él con todos los permisos que tiene. Cualquier otra persona solo actúa sobre él con los permisos de sus equipos que son sus propietarios, cada uno con su propio alcance y sus etiquetas: el permiso de otro equipo no llega a ningún registro privado del que ese equipo no sea propietario. Esto vale para todo lo que se hace con el registro y con lo que le pertenece —editarlo, cambiar su estado, sus notas, propietarios, roles, etiquetas, alertas vinculadas, miembros del episodio y llamadas, y eliminarlo— desde el panel, la API, las acciones masivas, Slack, Microsoft Teams u OneUptime AI. Los Propietarios del proyecto y Administradores del proyecto cambian cualquier registro privado, y una clave de API solo lo hace con `ProjectOwner` o `ProjectAdmin`.

| Alguien en el equipo 1 y el equipo 2 | Un incidente privado del equipo 2 | Un incidente público del equipo 2 |
| --- | --- | --- |
| El equipo 1 tiene `ProjectMember` y el equipo 2 `Viewer` | Lo ve y no cambia nada | Lo cambia a través del equipo 1 |
| El equipo 1 tiene `IncidentMember` con alcance Propios y el equipo 2 `Viewer` | Lo ve y no cambia nada | Lo ve y no cambia nada |
| El equipo 2 también tiene `IncidentMember` | Lo cambia a través del equipo 2 | Lo cambia a través de cualquiera de los dos |

Un equipo que es propietario de registros privados pero no tiene permisos, uno que solo sirve para agrupar personas, deja que sus miembros los vean y no cambien ninguno. En la página de un registro privado, un cambio que los equipos propietarios de la persona no pueden hacer aparece bloqueado y dice por qué. Para que pueda hacerlo, dé el permiso a un equipo propietario, haga propietario a un equipo que tenga el permiso o haga propietaria a la persona.

Lo que se hace a propósito de un registro privado sigue la misma regla: avisar a alguien por él (**Ejecutar política de guardia**, **Avisar ahora** y los avisos desde Slack, Microsoft Teams, Mattermost u OneUptime AI), iniciar un runbook para él o hacer avanzar esa ejecución, y aprobar, ensayar o descartar una corrección que OneUptime AI propuso para él. Cada acción requiere su propio permiso, como activar políticas de guardia o iniciar ejecuciones de runbooks, y en un registro privado solo lo prestan los equipos que son sus propietarios, además de las personas nombradas como sus propietarios. A cualquier otra persona se le rechaza con el motivo, y no se avisa, ejecuta ni cambia nada.

Lo que se hace y se envía a propósito de un registro privado solo lo leen quienes pueden leer el registro: sus ejecuciones de políticas de guardia, sus ejecuciones de runbooks, las correcciones propuestas para él y los registros de los correos, SMS, llamadas, notificaciones push, mensajes de chat, webhooks y solicitudes de IA que OneUptime envió sobre él. Las personas avisadas por él siguen viendo su aviso.

Al eliminar un registro privado se elimina todo esto con él, se elimine como se elimine: de uno en uno o muchos a la vez, desde el panel, la API, Terraform o MCP, por la retención de registros resueltos o junto con su proyecto. Las ejecuciones de runbooks y las correcciones se eliminan con el incidente o la alerta a los que están vinculadas, sean privados o no.

Los comandos que un Runner ejecutó para una ejecución de runbook o una corrección, con lo que imprimieron, solo los leen quienes pueden leer la ejecución o la corrección. Se eliminan con la ejecución. Los comandos de una corrección eliminada se conservan, como registro de lo que se ejecutó en su infraestructura, y solo los Propietarios del proyecto y Administradores del proyecto los leen. Los comandos que OneUptime AI ejecutó para su propio trabajo siguen a ese trabajo. Los de un chat, en Preguntar a la IA o en la conversación de IA de un incidente o una alerta, solo los lee la persona que preguntó, no los Propietarios del proyecto ni los Administradores del proyecto, y nadie una vez eliminado el chat. Los de una investigación los leen quienes pueden leer el incidente o la alerta que investigó y, una vez eliminado ese registro, solo los Propietarios del proyecto y los Administradores del proyecto. Una clave de API no lee los comandos de ningún chat.

El trabajo de OneUptime AI en el código también sigue a un incidente o una alerta privados. Las tareas de Code iniciadas desde su investigación o desde una de sus correcciones, sus respuestas y las pull requests que abrieron solo las leen quienes pueden leer el registro, en las listas, filtros, búsquedas y recuentos de Code igual que en la página de una tarea, y, una vez eliminado el registro, solo los Propietarios del proyecto y los Administradores del proyecto. Abrir una pull request desde un registro privado, con **Abrir pull request de corrección**, con **Abrir una pull request al código** bajo una de sus correcciones o para una de las acciones de seguimiento de su post mortem, requiere lo mismo que aprobar sus correcciones, a través de los equipos que son sus propietarios, además de las personas nombradas como sus propietarios. A cualquier otra persona se le rechaza con el motivo, y en la página del registro esos botones están bloqueados e indican por qué. Todos los que tienen acceso al repositorio leen la pull request, así que una sobre un registro privado dice lo que hace el cambio y nada del registro, ni su título ni el análisis de la investigación. Un Runner anterior a este cambio no recibe una corrección así, y la tarea falla indicando que hay que actualizar el Runner.

El trabajo que solo contiene un incidente o una alerta privados también los sigue: una tarea de Code pedida con el registro como contexto o a la que una respuesta lo añadió, la tarea de una acción de seguimiento de un post mortem y una pull request que OneUptime AI abrió desde la conversación de IA del registro o desde Preguntar a la IA sobre él. Cada uno solo lo leen quienes pueden leer todos los registros que contiene y, una vez eliminado uno de ellos, solo los Propietarios del proyecto y los Administradores del proyecto. La petición para la acción de seguimiento de un incidente privado nombra el incidente solo por su número y pide a OneUptime AI que lo deje fuera de la pull request.

Lo que OneUptime AI guardó, o aquello a lo que una respuesta añadió después un registro privado, sigue al registro tal como es ahora:

- La revisión de producción de una pull request muestra, cuenta y nombra solo los incidentes que puedes leer ahora. Los puntos de OneUptime AI sobre los demás se omiten. El comentario ya publicado en la pull request se queda como estaba.
- Una pull request que OneUptime AI abre desde un chat también contiene los incidentes y las alertas que el chat abrió uno por uno, y los de una lista cuyo título cita la pull request.
- La corrección de una excepción, la pull request de corrección de una investigación, la corrección de rendimiento de una traza, la pull request al código de una corrección y la corrección en curso de un insight de IA o de una función en Perfiles dicen que una tarea está oculta cuando contiene un incidente o una alerta privados que no puedes abrir. No muestran ni su progreso ni su pull request.

Un registro que nombra uno privado sin formar parte de él, como un problema de Data Security, un caso de seguridad, un envío de formulario, una grabación de sesión, o una alerta o un incidente públicos en un episodio privado, se lee como antes. Solo quienes pueden leer el registro privado ven allí su título y sus demás campos: para cualquier otra persona, un filtro por ellos no lo encuentra, y una lista que lo nombra no se puede ordenar por ellos.

Los flujos de trabajo no actúan sobre registros privados. Los pasos de un flujo de trabajo actúan como Administrador del proyecto, pero nunca reciben prestada su visión de los incidentes, alertas y episodios privados: no encuentran ninguno, no cambian ninguno ni le añaden nada, y un flujo de trabajo no se inicia con uno ni con nada que le pertenezca. Consulte [Qué pueden hacer los pasos de un flujo de trabajo](/docs/workflows/configuration#qué-pueden-hacer-los-pasos-de-un-flujo-de-trabajo).

### Reglas que pertenecen a equipos

Una regla de guardia de incidentes o de alertas, una regla de guardia de episodios, una regla de propietarios de incidentes y una regla de notificación de Slack o Microsoft Teams pueden pertenecer a equipos. Una regla que no pertenece a ningún equipo es del proyecto: la cambian todos aquellos cuyos permisos les dejan cambiar reglas de su tipo. Una regla que pertenece a equipos solo se cambia y se elimina con los permisos de los equipos a los que pertenece, y también la cambian los Propietarios del proyecto y Administradores del proyecto. Todos los que pueden leer reglas la siguen leyendo y ven a qué equipos pertenece.

Elija los equipos en el formulario de la regla, en **Equipos responsables** dentro de **Más campos**. Elegirlos requiere el permiso sobre los equipos del tipo de regla, como `CreateIncidentOnCallRuleOwningTeam`, que tienen los Propietarios del proyecto y Administradores del proyecto. Añadir o quitar equipos de una regla cambia la regla, así que, en cuanto una regla pertenece a equipos, solo esos equipos y los Propietarios del proyecto y Administradores del proyecto cambian a quién pertenece. En una lista de reglas, una regla que solo pertenece a otros equipos es de solo lectura para usted: sus acciones de editar y eliminar están bloqueadas y nombran los equipos a los que pertenece.

El permiso de cada equipo alcanza las reglas que pertenecen a ese equipo. Alguien que está en dos equipos, uno que puede editar reglas de guardia y otro que solo puede leerlas, edita todas las reglas que no pertenecen a ningún equipo y las del primer equipo, y solo lee las que pertenecen únicamente al segundo. Una clave de API solo cambia una regla que pertenece a equipos con `ProjectOwner` o `ProjectAdmin`; un paso de un workflow actúa como Administrador del proyecto. A través de la API y de Terraform, los equipos responsables de una regla son registros propios, como `oneuptime_incident_on_call_rule_owning_team`.

## Recetas

**Un equipo que solo observa.** Cree el equipo con **Visor** en **Acceso**. Para solo algunas áreas, elija **Elegir los permisos más tarde** y añada los roles `*Viewer` por área que deba ver.

**Ingenieros de guardia que gestionan sus propios servicios.** Dé al equipo `MonitorAdmin`, `IncidentMember` y `OnCallMember` con alcance **Propios**, y luego añada al equipo como propietario de los monitores, las políticas de guardia y las programaciones que opera. Lo que sus personas crean con estos permisos ya es suyo.

**Colaboradores externos alejados de producción.** Dé al equipo los roles que necesite con alcance **Todos** y añada después un **permiso bloqueado** (en **Más ajustes**, en la página Permisos del equipo) para las capacidades sensibles, restringido a la etiqueta `Production`.

**Un pipeline de CI que solo informa de despliegues.** Cree una clave de API con **Elegir los permisos más tarde** y añada después en su página solo los permisos granulares que necesite, sin roles.

**Alguien que no debe cambiar la facturación ni ver las facturas.** Dele `ProjectMember`, no `ProjectAdmin`: un Administrador del proyecto no puede cambiar el plan, los métodos de pago ni los saldos, pero lee y descarga las facturas. Para que alguien lea las páginas de facturación sin cambiar nada, dele `BillingViewer`.

Cuando el acceso no es el que espera:

:::details Alguien no puede ver o cambiar algo que debería
Compruebe que haya aceptado la invitación: un miembro de equipo pendiente no tiene permisos. Después abra cada uno de sus equipos: un bloqueo sin etiquetas en cualquier equipo retira la capacidad, y un alcance **Propios** o por etiquetas solo alcanza los recursos propios o etiquetados. Un botón bloqueado nombra el permiso que necesita, o el bloqueo que lo rechaza. En un incidente, una alerta o un episodio privado solo cuentan los permisos de los equipos que son sus propietarios y los de las personas nombradas como sus propietarias: consulte [Incidentes, alertas y episodios privados](/docs/permissions/index#incidentes-alertas-y-episodios-privados).
:::

:::details Alguien puede hacer más de lo que espera
Su acceso es la unión de todos los equipos en los que está, así que busque un permiso concedido en cada equipo, incluidos **Admin** y **Owners**. Para quitar una capacidad, concedan lo que concedan sus equipos, añada un permiso bloqueado en uno de sus equipos.
:::

## Siguientes pasos

:::cards
- [Referencia de permisos](/docs/permissions/reference): Cada rol y cada permiso granular, generados desde el código fuente de OneUptime.
- [SSO](/docs/identity/sso): Deje que las personas inicien sesión con su proveedor de identidad.
- [SCIM](/docs/identity/scim): Cree usuarios y pertenencias a equipos desde su proveedor de identidad.
- [Referencia de la API](/docs/api-reference/api-reference): Llame a la API con una clave de API y sus permisos.
:::
