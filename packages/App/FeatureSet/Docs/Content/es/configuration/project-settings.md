# Ajustes del proyecto

Los ajustes del proyecto contienen lo que se aplica al proyecto entero: su nombre, las herramientas a las que se conecta, sus claves, cómo inician sesión las personas, su facturación y su registro de auditoría. Casi todo se configura una vez y se revisa pocas veces. Esta página es un mapa de ellos, y cubre los ajustes que no tienen página propia: los detalles del proyecto, las etiquetas y la eliminación del proyecto.

:::cards
- [Encontrar un ajuste](#encontrar-un-ajuste): Qué contiene cada sección del menú lateral.
- [Los detalles del proyecto](#los-detalles-del-proyecto): Su nombre, su ID y el acceso del soporte.
- [Nombres únicos](#nombres-únicos): Si dos registros del mismo tipo pueden compartir un nombre.
- [Productos](#productos): Los productos que este proyecto muestra y los que oculta.
- [Etiquetas](#etiquetas): Marcas para recursos, permisos y reglas.
- [Eliminar el proyecto](#eliminar-el-proyecto): Qué se necesita y qué se va con él.
:::

## Abrir los ajustes del proyecto

Vaya a **Productos → Ajustes → Ajustes del proyecto**. El menú lateral agrupa las páginas en secciones, y solo **Básico** empieza abierta: haga clic en el título de una sección para abrirla. Una sección se abre sola en cualquier página que contenga.

```mermaid title="Qué contienen los ajustes del proyecto"
flowchart LR
    settings["Ajustes del proyecto"] --> project["El proyecto: detalles,<br/>etiquetas, importaciones"]
    settings --> connect["Lo que conecta:<br/>chat, telemetría, IA"]
    settings --> access["Quién entra: claves,<br/>dominios, inicio de sesión"]
    settings --> records["Dinero y registros:<br/>facturación, auditoría"]
```

## Antes de empezar

- **Un rol que pueda cambiar el proyecto.** Los Propietarios del proyecto y los Administradores del proyecto cambian la mayoría de estos ajustes. La facturación, los canales de notificación y la eliminación del proyecto requieren más, como dice cada sección.
- **En OneUptime Cloud, el plan que incluye un ajuste.** Algunos ajustes necesitan un plan: consulte [Ajustes que necesitan un plan](/docs/configuration/billing#ajustes-que-necesitan-un-plan).

## Encontrar un ajuste

| Sección | Páginas | Dónde leer más |
| --- | --- | --- |
| **Básico** | **Proyecto**, **Productos**, **Etiquetas**, **Conectar fuentes de datos**, **Incorporación de miembros** | [Los detalles del proyecto](#los-detalles-del-proyecto), [Nombres únicos](#nombres-únicos), [Productos](#productos), [Etiquetas](#etiquetas) |
| **Espacio de trabajo** | **Slack**, **Microsoft Teams**, **Mattermost**, **Matrix**, **Reglas de notificación**, **Videollamadas** | [Slack](/docs/workspace-connections/slack), [Microsoft Teams](/docs/workspace-connections/microsoft-teams), [Mattermost](/docs/workspace-connections/mattermost), [Matrix](/docs/workspace-connections/matrix), [Videollamadas](/docs/workspace-connections/video-calls) |
| **Telemetría y APM** | **Claves de ingesta**, **Retención de datos**, **Privacidad y limpieza**, **Uso** | [Claves de ingesta](/docs/telemetry/ingestion-keys), [Retención de datos](/docs/telemetry/data-retention), [Filtros de descarte y reglas de depuración](/docs/telemetry/drop-filters-and-scrub-rules), [Uso de telemetría](/docs/telemetry/usage) |
| **Notificaciones** | **Canales de notificación**, **Registros de notificación**, **Aplicaciones móviles** | [Notificaciones](#notificaciones) |
| **IA** | **Funciones de IA**, **Proveedores de LLM**, **Créditos de IA**, **Servidor MCP**, **Servidores MCP externos**, **Resultados de IA**, **Actividad de IA** | [Proveedores de LLM](/docs/ai/llm-provider), [Servidores MCP externos](/docs/ai/external-mcp-servers), [Servidor MCP](/docs/ai/mcp-server), [AI SRE](/docs/ai/ai-sre#control-de-costes) |
| **Avanzado** | **Dominios**, **Claves de API**, **Importar desde otra herramienta** | [Dominios personalizados](/docs/status-pages/branding-and-domains#dominios-personalizados), [Claves de API](/docs/permissions/index#claves-de-api), [Migrar desde Opsgenie](/docs/moving-to-oneuptime/opsgenie) y las demás guías de migración |
| **Facturación y facturas** | **Facturación**, **Facturas** | [Facturación y uso](/docs/configuration/billing) |
| **Seguridad** | **SSO**, **SCIM**, **Registros de auditoría** | [SSO](/docs/identity/sso), [SCIM](/docs/identity/scim), [Registros de auditoría](/docs/configuration/audit-logs), [Exportación del registro de auditoría](/docs/configuration/audit-log-export) |
| **Zona de peligro** | **Eliminar proyecto** | [Eliminar el proyecto](#eliminar-el-proyecto) |

**Facturación y facturas** y **Créditos de IA** solo existen en OneUptime Cloud: una instalación autoalojada no tiene facturación.

## Los detalles del proyecto

**Ajustes del proyecto → Básico → Proyecto** contiene las tarjetas del proyecto: **Detalles del proyecto**, **Nombres únicos** y, en OneUptime Cloud, **Acceso del soporte al cliente**.

**Detalles del proyecto** muestra el nombre del proyecto y su ID:

- **Nombre del proyecto**: haga clic en **Editar Proyecto** para cambiar el nombre del proyecto. Un nombre tiene al menos 2 caracteres. Cambiar el nombre requiere un Propietario del proyecto, o el permiso para editar el proyecto o para gestionar la facturación.
- **ID del proyecto**: cópielo para la API, la CLI y Terraform, o cuando escriba al soporte.
- **Residencia de datos**: en OneUptime Cloud, dónde deben guardarse los datos de su proyecto, cuando OneUptime lo ha registrado. Solo OneUptime lo establece.

**Acceso del soporte al cliente**, en OneUptime Cloud, decide si el equipo de soporte de OneUptime puede abrir el proyecto. Active **Permitir que el soporte de OneUptime acceda a este proyecto** cuando quiera su ayuda: OneUptime pregunta antes, porque entonces el soporte puede ver y cambiar todo en el proyecto, y usted hace clic en **Dejar entrar al soporte**. Desactívelo cuando terminen: se guarda al instante. Los Propietarios del proyecto y los Administradores del proyecto lo cambian.

## Nombres únicos

**Nombres únicos**, en **Ajustes del proyecto → Básico → Proyecto**, decide si dos registros del mismo tipo pueden compartir un nombre en el proyecto. Mientras **Exigir nombres únicos** está activado, OneUptime rechaza un nombre que ya tiene otro registro del mismo tipo, tanto si se escribe aquí como si se envía por la API o se define en Terraform, y sin importar mayúsculas ni espacios: `API Health Check` y `api health check` son un mismo nombre. El interruptor se guarda en cuanto lo cambia. Los Propietarios del proyecto y los Administradores del proyecto lo cambian.

Está activado en un proyecto nuevo. Un proyecto que ya existía antes lo mantiene desactivado, porque los clientes de la API y las configuraciones de Terraform del proyecto pueden depender de nombres que se repiten: actívelo cuando esté listo.

Debajo del interruptor, la tarjeta enumera cada nombre que el proyecto ya tiene más de una vez, tipo por tipo, con un enlace a cada registro y el día en que se creó. Un presupuesto de OpenStack se abre en la página **Gasto** de su nube, y un resumen de espacio de trabajo en la pestaña **Resumen** de su página de Slack, Microsoft Teams, Mattermost o Matrix. Los agentes de IA no tienen página en el panel, así que la tarjeta los nombra sin enlace y lo indica. Activar el interruptor no rechaza nada de lo que existe: esos registros siguen funcionando hasta que alguien les cambie el nombre, y solo un registro nuevo o un cambio de nombre necesita un nombre propio. Guardar un registro de nuevo con su propio nombre, con cualquier combinación de mayúsculas, no es un cambio de nombre.

La propia lista de cada tipo también marca esos registros, con **Mismo nombre que otro elemento de tipo monitor** (o plantilla, clave, etc.) y el día en que se creó cada uno, y dice encima de la lista cuántos hay. Una lista solo marca los registros que usted puede abrir.

Diga lo que diga el interruptor, un formulario avisa mientras escribe un nombre que ya tiene otro registro de su tipo, y enlaza a ese registro. Mientras el interruptor está activado, el aviso también dice que guardar se rechazaría.

El interruptor se aplica a los tipos que usted nombra y elige por su nombre: monitores, grupos de monitores, sondas, SLO, las plantillas de incidentes, alertas, mantenimientos y páginas de estado, claves de API, claves de ingesta, roles personalizados, proveedores de LLM, pipelines, presupuestos y conexiones. Los eventos y los registros de lo que ocurrió repiten sus nombres a propósito y quedan fuera: incidentes, alertas, episodios, eventos de mantenimiento y anuncios de páginas de estado, y también lo que OneUptime descubre, como hosts y pods. Los equipos, las etiquetas, las políticas de guardia, las programaciones de guardia, las páginas de estado, los flujos de trabajo y algunos otros tipos tienen un nombre propio en todo proyecto, diga lo que diga el interruptor.

Cuando OneUptime nombra un registro por usted, como un monitor creado a partir de una recomendación o uno importado, y el nombre está ocupado, le añade un número en lugar de rechazarlo: `API Health Check 2`.

## Productos

**Ajustes del proyecto → Básico → Productos** elige los productos que este proyecto muestra en su menú **Productos**, en Inicio y en la lista de la búsqueda. Cada producto tiene un interruptor que se guarda al cambiarlo: activado, muestra el producto. Usuarios, Equipos y Ajustes del proyecto se muestran siempre, y **Mostrar todos los productos** los vuelve a mostrar todos.

Un producto oculto no está desactivado. Pasa a **Más productos**, la última fila del menú **Productos**: la búsqueda lo sigue encontrando, sus páginas y su API siguen funcionando, y sus datos siguen llegando. Quien lo fijó conserva su fijación.

En un servidor autoalojado, un administrador maestro también puede desactivar un producto para todos los proyectos, en **Ajustes → Productos** del Admin Dashboard (consulta [Ejecuta solo lo que necesitas](/docs/installation/docker-compose#ejecuta-solo-lo-que-necesitas)). Un producto así no tiene interruptor aquí: dice **Desactivado en este servidor**, junto con quién puede activarlo.

Todos los productos se muestran hasta que alguien los oculta aquí. Ningún producto se oculta solo: lo que un Propietario del proyecto o Administrador del proyecto dijo en Inicio que el proyecto venía a hacer solo prepara allí los primeros pasos, y un producto sin configurar sigue en su sitio en el menú.

Cada producto dice lo que es para este proyecto: **En uso**, **Sin configurar** o, en OneUptime Cloud, el plan que necesita. Cuando un producto oculto empieza a recibir datos, Inicio se lo dice a los Propietarios del proyecto y a los Administradores del proyecto y ofrece **Mostrarlo** o **Mantener oculto**.

Los Propietarios del proyecto, los Administradores del proyecto y quien pueda editar el proyecto la cambian; los demás miembros del proyecto pueden verla.

Bajo **Monitores**, el interruptor **Grupos de monitores** añade los grupos de monitores al menú Monitores. Está desactivado en un proyecto nuevo, se guarda al moverlo y desactivarlo no elimina ningún grupo. Cambiarlo requiere el rol Propietario del proyecto, o un rol personalizado con el permiso Edit Project o Manage Billing. Consulte [Grupos de monitores](/docs/monitor/monitor-groups).

## Etiquetas

Las etiquetas son marcas que pone en monitores, incidentes, páginas de estado y otros recursos. Filtran y agrupan las listas, y limitan hasta dónde llegan los permisos de un equipo y las reglas del proyecto.

:::steps
### Abrir las etiquetas

Vaya a **Ajustes del proyecto → Básico → Etiquetas**.

### Crear una etiqueta

Haga clic en **Crear Etiqueta**. Dele un **Nombre** y, si quiere, una **Descripción**. **Color de la etiqueta** ya está elegido, un color que ninguna etiqueta de la página usa todavía: elija otro si lo prefiere. Haga clic en **Crear Etiqueta** para guardarla.
:::

En OneUptime Cloud, crear y cambiar etiquetas requiere el plan Growth. Consulte [Etiquetas](/docs/permissions/index#etiquetas) para ver cómo las etiquetas limitan los permisos, y [Reglas de etiquetas y propietarios](/docs/configuration/label-and-owner-rules) para etiquetar los recursos al crearlos.

En una lista, las etiquetas de un registro se muestran una debajo de otra; cuando hay más de cuatro, se muestran las tres primeras con un enlace al resto. Dondequiera que se listen etiquetas (en las listas, en la página de un registro y en cada selector de etiquetas), aparecen en orden natural: primero las etiquetas cuyo nombre empieza por un número, en el orden de ese número (`2. Team` antes que `10. Owner`), y después las demás por orden alfabético, sin distinguir mayúsculas y minúsculas. Para elegir el orden de sus etiquetas, empiece su nombre con un número, como `1. Category` y `2. Subcategory`.

### Archivar una etiqueta

Para retirar una etiqueta, archívela desde el menú **⋯** de su fila en lugar de eliminarla. Todo lo que tiene la etiqueta la conserva y puede seguir filtrando por ella, pero nadie puede volver a añadirla a nada: cada selector de etiquetas la omite, y la API, Terraform y MCP la rechazan. El diálogo enumera las reglas y los permisos configurados para usar la etiqueta, que la siguen usando hasta que los cambie. Las etiquetas archivadas se listan aparte, en la sección plegada **Etiquetas archivadas**, donde **Desarchivar** devuelve una. **Eliminar** enumera primero todo aquello de lo que se quitaría la etiqueta y ofrece **Archivar en su lugar**.

**Usado por**, en el menú de la fila de una etiqueta, cuenta los registros de cada tipo que llevan la etiqueta y los abre página a página. Los registros que no puedes abrir se cuentan, pero no se nombran.

Una etiqueta que tiene el mismo nombre que otra etiqueta, de cuando los nombres no tenían que ser distintos, se marca con **Mismo nombre que otra etiqueta**, y la lista indica cuántas hay: compare dónde se usa cada una, con **Usado por**, y luego cambie el nombre de una con **Cambiar nombre** en su fila.

## Notificaciones

**Ajustes del proyecto → Notificaciones** contiene cómo envía notificaciones el proyecto:

- **Canales de notificación**: la tarjeta **Canales de notificación** activa o desactiva SMS, llamadas telefónicas, WhatsApp y Telegram para el proyecto. Los cuatro empiezan desactivados. Los activa un Propietario del proyecto, un **Administrador de facturación** o alguien con **Manage Billing**. La página también contiene, plegados en **Más ajustes**, cómo se avisa por defecto a los miembros, en **Secuencia predeterminada para nuevos miembros** y **Teléfono para las personas de guardia** (consulte [La secuencia predeterminada](/docs/notifications/on-call-rules#la-secuencia-predeterminada)), si las llamadas de guardia distinguen el buzón de voz de una persona, en **Buzón de voz en las llamadas de guardia** (consulte [Buzón de voz en las llamadas de guardia](/docs/self-hosted/twilio-integration#buzón-de-voz-en-las-llamadas-de-guardia)), lo que dicen las llamadas de guardia en lugar del título, en **Mensaje de las llamadas** (consulte [Qué dice una llamada](/docs/notifications/on-call-rules#qué-dice-una-llamada)), los servidores de correo propios del proyecto, en **Configuraciones de SMTP personalizado** (consulte [SMTP](/docs/emails/smtp)), y su propia cuenta de Twilio (consulte [Integración de Twilio](/docs/self-hosted/twilio-integration)). En OneUptime Cloud, contiene el saldo con el que se pagan estos mensajes: consulte [Saldos prepagados](/docs/configuration/billing#saldos-prepagados).
- **Registros de notificación**: cada notificación que envió el proyecto, con una pestaña por canal: **Correo electrónico**, **SMS**, **WhatsApp**, **Telegram**, **Webhook**, **Llamada**, **Push** y **Espacio de trabajo**. La pestaña **Webhook** guarda de cada dirección solo el esquema y el host: el resto es el secreto del webhook. Qué significa cada estado: [Registros de notificación](/docs/notifications/notification-logs).
- **Aplicaciones móviles**: dónde conseguir las aplicaciones para iOS y Android. Consulte [Visión general de las aplicaciones](/docs/mobile-desktop-apps/index).

## Eliminar el proyecto

Eliminar un proyecto elimina todo lo que contiene, para cada miembro: sus monitores, incidentes, páginas de estado y configuración de guardias de inmediato, y su telemetría en el plazo de un día. Nada lo recupera.

:::steps
### Abrir la zona de peligro

Vaya a **Ajustes del proyecto → Zona de peligro → Eliminar proyecto**.

### Hacer clic en Eliminar proyecto

Haga clic en **Eliminar proyecto**. Un diálogo le pide que confirme.

### Escribir el nombre del proyecto

Escriba el nombre exactamente como es. **Eliminar proyecto** sigue bloqueado hasta que lo haga. En OneUptime Cloud, el diálogo también pregunta por qué se va: la respuesta es opcional.

### Confirmar

Haga clic en **Eliminar proyecto**. OneUptime elimina el proyecto y le saca de él.
:::

> [!CAUTION]
> Eliminar el proyecto no se puede deshacer. Requiere un Propietario del proyecto, o el permiso para eliminar el proyecto.

En OneUptime Cloud, eliminar el proyecto es la forma de cancelar su plan: la facturación se detiene cuando se elimina el proyecto. Un proyecto facturado a través de un marketplace en la nube recibe un último cargo por su uso, y su compra en el marketplace sigue activa hasta que la cancele allí.

## Solución de problemas

:::details Parece que falta una sección del menú lateral
Todas las secciones salvo **Básico** empiezan plegadas. Haga clic en el título de la sección para abrirla. En una instalación autoalojada no hay sección **Facturación y facturas** ni página **Créditos de IA**.
:::

:::details Editar Proyecto está bloqueado
Cambiar el nombre del proyecto requiere un Propietario del proyecto, o el permiso para editar el proyecto o para gestionar la facturación. El botón bloqueado nombra el permiso que necesita.
:::

:::details Eliminar proyecto sigue bloqueado en el diálogo
Escriba el nombre del proyecto exactamente como lo muestra el diálogo: las mayúsculas y minúsculas cuentan.
:::

:::details Se rechaza un nombre porque el proyecto exige nombres únicos
Otro registro del mismo tipo tiene ese nombre, sin importar mayúsculas ni espacios. Elija otro nombre, o cambie primero el nombre del otro registro: **Nombres únicos**, en **Ajustes del proyecto → Básico → Proyecto**, enumera los nombres que el proyecto tiene más de una vez, con un enlace a cada registro. Si solo un registro archivado tiene el nombre, desarchive ese registro o elija otro nombre.
:::

## Próximos pasos

:::cards
- [Invitar a personas](/docs/permissions/inviting-people): Traer a su equipo al proyecto.
- [Facturación y uso](/docs/configuration/billing): Su plan, métodos de pago, facturas y uso.
- [Registros de auditoría](/docs/configuration/audit-logs): Ver quién cambió qué en el proyecto.
- [SSO](/docs/identity/sso): Permitir que las personas inicien sesión con su proveedor de identidad.
:::
