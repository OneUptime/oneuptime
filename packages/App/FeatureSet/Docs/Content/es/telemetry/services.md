# Servicios

Servicios enumera las aplicaciones y los microservicios que ejecuta. OneUptime añade un servicio la primera vez que llega su telemetría y luego reúne sus registros, trazas, métricas, excepciones, incidentes y propietarios en una sola página, para que cualquiera sepa qué hace un servicio, quién es su responsable y cómo está. Para elegir entre un servicio, un grupo de monitores y una etiqueta, consulte [¿Cuál uso?](/docs/introduction/which-one#grupo-de-monitores-servicio-o-etiqueta).

:::cards
- [Cómo entra un servicio en el catálogo](#cómo-entra-un-servicio-en-el-catálogo): Su `service.name`, con su primera telemetría.
- [Encontrar un servicio](#encontrar-un-servicio): La lista, sus filtros y sus columnas.
- [Las páginas de un servicio](#las-páginas-de-un-servicio): Todo sobre un servicio.
- [Archivar o eliminar un servicio](#archivar-o-eliminar-un-servicio): Conservar su historial o quitarlo.
:::

## Cómo entra un servicio en el catálogo

No tiene que crear servicios. Cada lote de telemetría nombra el servicio que lo envió en su atributo de recurso `service.name`. OneUptime archiva el lote bajo el servicio con ese nombre y crea el servicio cuando el proyecto aún no tiene ninguno.

```mermaid title="Adónde va un lote de telemetría"
flowchart TB
    batch["Telemetría con<br/>un service.name"] --> find{"¿Hay un servicio<br/>con ese nombre?"}
    find -->|"Sí"| known["Archivado en<br/>ese servicio"]
    find -->|"No"| create["Servicio creado,<br/>con ese nombre"]
    create --> rules["Se aplican las reglas<br/>de etiquetas y dueños"]
    known --> update["Visto por última vez<br/>y detalles al día"]
    rules --> update
```

- **El nombre es la identidad del servicio.** Se compara sin distinguir mayúsculas y minúsculas, así que `Checkout-API` y `checkout-api` son un solo servicio. Un `service.name` nuevo inicia un servicio nuevo.
- **Dos servicios nunca comparten un nombre para mostrar.** Cuando un `service.name` nuevo ya es el **Nombre para mostrar** de otro servicio, el servicio nuevo se muestra con un número detrás, como `checkout-api (2)`. Su telemetría es solo suya, y puede cambiar el nombre de los dos servicios.
- **Los contenedores se nombran solos.** La telemetría de los agentes de Docker y Podman nombra un servicio según su contenedor cuando no tiene `service.name`.
- **Una clave de ingesta puede fijar el servicio.** Los datos de OpenTelemetry enviados con una clave que tiene un **Nombre de servicio fijado** se archivan con ese nombre, diga lo que diga su `service.name`. Consulte [Claves de ingesta](/docs/telemetry/ingestion-keys#proteger-una-clave-de-navegador).
- **Los navegadores y los teléfonos no son servicios.** La telemetría de un navegador o de una aplicación móvil, y todo lo que se envía con una clave de Navegador o de Móvil, pertenece a una [aplicación RUM](/docs/rum/applications).
- **Las etiquetas pueden llegar con la telemetría.** Un atributo de recurso llamado `oneuptime.label.<name>` añade la etiqueta `<name>:<value>` al servicio, como `oneuptime.label.team=payments` para `team:payments`.

Cada vez que llega telemetría, el **Visto por última vez** del servicio avanza, y sus detalles se actualizan a partir de los atributos de recurso que la acompañan:

| Detalle | Del atributo |
| --- | --- |
| Versión del servicio | `service.version` |
| Entorno de despliegue | `deployment.environment.name`, o `deployment.environment` |
| Espacio de nombres del servicio | `service.namespace` |
| Entorno de ejecución | `process.runtime.name` y `process.runtime.version` |
| Tecnología | `telemetry.sdk.language`, o el entorno de ejecución |
| Nube | `cloud.provider`, `cloud.platform`, `cloud.region` y `cloud.account.id` |

## Antes de empezar

- **Telemetría que llega** con un `service.name`. Consulte [OpenTelemetry](/docs/telemetry/open-telemetry): `OTEL_SERVICE_NAME` lo establece.
- **Un rol que pueda leer servicios.** Propietario del proyecto, Administrador del proyecto, Miembro del proyecto, Visor, Administrador de ajustes, Miembro de ajustes o Visor de ajustes, o un rol personalizado con el permiso Read Service. Crear, cambiar y eliminar servicios requiere Propietario del proyecto, Administrador del proyecto, Miembro del proyecto, Administrador de ajustes o Miembro de ajustes, o los permisos de servicio correspondientes.

## Encontrar un servicio

Vaya a **Productos → Recursos → Servicios**. **Todos los servicios** enumera cada servicio con su **Nombre**, **Salud**, **Descripción**, **Tecnología**, **Visto por última vez**, **Etiquetas** y **Propietarios**.

- Busque por nombre o descripción, y filtre por propietario o etiqueta con la barra situada sobre la lista.
- Seleccione varios servicios para añadirles etiquetas o propietarios a todos a la vez, o para archivarlos.
- Haga clic en un servicio para abrir sus páginas.

Para añadir un servicio antes de que llegue su telemetría, por ejemplo para fijar primero sus propietarios, haga clic en **Crear Servicio** e introduzca su **Nombre** exactamente como será su `service.name`. Las reglas de etiquetas y de propietarios se aplican a él como a un servicio descubierto. Una vez guardado, se abre la guía de configuración de OpenTelemetry con ese nombre en cada fragmento de código, y su último paso, **Esperar a que se conecte**, indica cuándo llegan los primeros datos del servicio.

## Las páginas de un servicio

El menú lateral de un servicio tiene seis secciones:

| Sección | Páginas |
| --- | --- |
| **Básico** | **Vista general**: solicitudes, tasa de errores y latencia p95 de sus spans, gráficos, despliegues en tiempo de ejecución, metadatos de catálogo y detalles. **Recomendaciones**: monitores listos para usar para el servicio, elegidos según su lenguaje. **Monitores**: los monitores que vigilan este servicio, donde puedes vincular monitores existentes o crear uno nuevo ya vinculado aquí. **Dependencias**: llamadores ascendentes y servicios, bases de datos y colas descendentes descubiertos a partir de la telemetría. **SLO**: los SLO que miden sus solicitudes, donde puedes crear uno que ya mide el servicio. **Propietarios**: las personas y los equipos responsables de él. **Campos personalizados**: los campos de metadatos personalizados de tu proyecto en el servicio. **Feed**: todo lo que le ha ocurrido, desde cómo se creó hasta cada cambio posterior. |
| **Telemetría** | Sus **Registros**, **Eventos de seguridad**, **Trazas**, **Métricas**, **Perfiles**, **Excepciones** y **Source maps**, ya filtrados a este servicio. |
| **Actividad** | Los **Incidentes**, las **Alertas** y los eventos de **Mantenimiento programado** que le afectan. |
| **Seguridad** | **Seguridad de datos**: los datos sensibles que contienen sus registros, trazas y excepciones, y qué corregir ([Datos sensibles en la telemetría](/docs/data-security/telemetry)). **Cumplimiento**: cómo están esos datos frente a cada marco, con un interruptor que desactiva un marco o un requisito para este servicio ([Cumplimiento de Seguridad de datos](/docs/data-security/compliance#en-la-página-de-un-recurso)). Aparece en cuanto Seguridad de datos ha escaneado la telemetría del servicio, y empieza contraída. |
| **Desarrolladores** | **Terraform**, **Crossplane**, **API**, **CLI** y **Asistentes de IA**: el servicio gestionado desde código. Empieza contraída. |
| **Avanzado** | **Ajustes**, **Registros de auditoría** y **Eliminar servicio**. **Avanzado** empieza contraído: despliéguelo primero. |

Junto a su nombre, la **Vista general** de un servicio indica si llega su telemetría: **Recibiendo datos** mientras ha llegado algo en los últimos 30 minutos, **Sin datos recientes** en cuanto deja de llegar y **Esperando datos** antes de su primera telemetría. Un servicio que solo envía spans mientras atiende solicitudes muestra **Sin datos recientes** siempre que nadie lo llama, así que eso por sí solo no es un fallo.

Los propietarios importan más allá de la página: un rol cuyo ámbito es Owned lee la telemetría de los servicios que le pertenecen a usted o a sus equipos. Consulte [Telemetría](/docs/permissions/index#telemetría).

La **Vista general** de un servicio tiene una tarjeta **Usado por**: los monitores que supervisan el servicio y los SLO que los miden. Archivar o eliminar el servicio, en sus páginas o desde la lista, los dice primero. Lo que no puedes abrir se cuenta, pero no se nombra.

## Cambiar un servicio

:::steps
### Abrir sus ajustes

Abra el servicio, despliegue **Avanzado** en su menú lateral y haga clic en **Ajustes**.

### Renombrarlo o describirlo

En **Detalles del servicio**, haga clic en **Editar detalles** para cambiar su **Nombre para mostrar**, **Descripción**, **Nombre del servicio (service.name)** o **Etiquetas**. La telemetría se asocia mediante **Nombre del servicio (service.name)**, por lo que cambiar el nombre para mostrar es seguro y mantiene la telemetría existente vinculada al mismo servicio.

### Elegir su color y su stack tecnológico

En **Ajustes del servicio**, haga clic en **Editar configuración**. El **Color del servicio** lo distingue en gráficos y listas; un servicio nuevo recibe uno propio. **Stack tecnológico** es opcional: déjelo vacío para mostrar el lenguaje detectado en su telemetría.

### Configurar los metadatos operativos

En **Metadatos operativos**, haga clic en **Editar metadatos operativos** para establecer **Nivel de servicio**, **Ciclo de vida**, **Política de guardia predeterminada**, **URL del repositorio** y **URL del runbook principal** del servicio.
:::

La misma página contiene la retención del servicio, plegada en **Más ajustes**. Las tarjetas **Retención de datos de telemetría** y **Retención por tipo de telemetría** conservan su telemetría más o menos tiempo que la retención predeterminada del proyecto. Forman parte de la [Enterprise Edition](/docs/self-hosted/enterprise), y del plan Scale en OneUptime Cloud; sin ellas, la página muestra lo que aportan y el servicio mantiene la retención del proyecto.

## Asignar etiquetas y propietarios automáticamente

Las reglas dan a los servicios nuevos sus etiquetas y propietarios al crearse, también a los descubiertos. Las encontrará en **Servicios → Ajustes → Reglas del propietario** y **Servicios → Ajustes → Reglas de etiquetas**; **Ajustes** empieza contraído en el menú lateral. Consulte [Reglas de etiquetas y propietarios](/docs/configuration/label-and-owner-rules).

## Archivar o eliminar un servicio

Archive un servicio que ya no vigila pero cuyo historial quiere conservar. Un servicio archivado se oculta en **Todos los servicios**, pero sigue recibiendo telemetría. Archívelo desde su página **Ajustes**, o seleccione varios en la lista. Para recuperar uno, abra **Servicios → Avanzado → Archivado**.

> [!WARNING]
> Eliminar un servicio también elimina sus source maps, y las reglas de canalización de métricas y los presupuestos de coste de LLM definidos para él. Si OneUptime sigue recibiendo su telemetría, el servicio se vuelve a crear, sin las etiquetas, los propietarios y los ajustes que le dio. Las [reglas de depuración](/docs/telemetry/drop-filters-and-scrub-rules#depurar-datos-sensibles) definidas para él se conservan y depuran esa telemetría como antes. Para quitarlo de la lista y conservarlo todo, archívelo en su lugar.

## Solución de problemas

:::details Un servicio aparece dos veces
Dos valores de `service.name` llegaron a OneUptime, por ejemplo desde dos versiones de su configuración o tras un cambio de nombre en un solo lado. La telemetría se asocia por nombre: haga que cada instancia informe el mismo `service.name` y luego archive o elimine el servicio que ya no necesite.
:::

:::details Mi servicio no está en el catálogo
Compruebe que su telemetría lleve un `service.name`. La telemetría de un navegador o de una aplicación móvil va a Real User Monitoring, y un host o un clúster sin nombre de servicio se archiva bajo ese host o clúster.
:::

:::details Visto por última vez va con retraso
**Visto por última vez** se actualiza aproximadamente una vez por minuto, no con cada lote, así que puede ir un minuto o así por detrás de la telemetría en directo.
:::

:::details Un servicio muestra "Sin datos recientes"
No ha llegado nada de él en los últimos 30 minutos. Es lo esperado en un servicio que solo envía telemetría mientras atiende solicitudes, cuando nadie lo llama. Si debería estar atendiendo solicitudes, comprueba que está en ejecución, que su exportador de OpenTelemetry llega a OneUptime y que sigue informando el mismo `service.name`: un nombre nuevo crea un servicio nuevo.
:::

## Próximos pasos

:::cards
- [Explorador de registros](/docs/telemetry/logs-explorer): Buscar en los registros de un servicio.
- [Explorador de trazas](/docs/telemetry/traces-explorer): Seguir sus solicitudes.
- [Excepciones](/docs/telemetry/exceptions): Revisar los errores que lanza.
- [Reglas de etiquetas y propietarios](/docs/configuration/label-and-owner-rules): Dar etiquetas y propietarios a los servicios nuevos.
:::
