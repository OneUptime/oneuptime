# Retención de datos

OneUptime conserva sus registros, trazas, métricas y perfiles durante un número de días y luego los elimina: 15 días, salvo que lo cambie. Esta página muestra cómo se calcula ese número, cómo cambiarlo para todo el proyecto y cómo conservar parte de la telemetría más o menos tiempo que el resto.

:::cards
- [Cuánto tiempo se conserva la telemetría](#cuánto-tiempo-se-conserva-la-telemetría): El orden en que OneUptime lee los ajustes.
- [Cambiar la retención del proyecto](#cambiar-la-retención-del-proyecto): Un solo número para toda su telemetría.
- [Conservar parte de la telemetría más o menos tiempo](#conservar-parte-de-la-telemetría-más-o-menos-tiempo): Por tipo, gravedad, estado o servicio.
- [Lo que cuesta la retención](#lo-que-cuesta-la-retención): La facturación en OneUptime Cloud, el disco si usa autoalojamiento.
:::

## Cuánto tiempo se conserva la telemetría

Cada registro, span, punto de métrica y muestra de perfil recibe su retención al llegar. OneUptime calcula cuántos días conservarlo, marca la fecha en que caduca y lo elimina después de esa fecha. Gana el ajuste más específico:

```mermaid title="Qué ajuste decide cuánto tiempo se conserva una entrada"
flowchart TB
    arrive["Llega un registro,<br/>un span o un punto<br/>de métrica"] --> resource{"¿Definida en su<br/>servicio o recurso?"}
    resource -->|"No"| byType{"¿Definida en el<br/>proyecto para<br/>este tipo?"}
    byType -->|"No"| projectDefault["Valor predeterminado<br/>del proyecto: 15 días<br/>salvo que lo cambie"]
    resource -->|"Sí"| stamped["Marcado con una<br/>caducidad: llegada<br/>más los días"]
    byType -->|"Sí"| stamped
    projectDefault --> stamped
    stamped --> deleted["Eliminado después<br/>de esa fecha"]
```

En detalle, OneUptime lee estos ajustes en este orden, y decide el primero que esté definido:

| Orden | Ajuste | Dónde se define |
| --- | --- | --- |
| 1 | Días para una gravedad de registro o un estado de span, para un servicio o recurso | **Retención por tipo de telemetría**, en **Más ajustes** de su página **Ajustes** |
| 2 | Días para un tipo de telemetría, para un servicio o recurso | La misma tarjeta |
| 3 | Días para todo lo que viene de un servicio o recurso | **Retención de datos de telemetría**, en **Más ajustes** de la misma página |
| 4 | Días para una gravedad de registro o un estado de span, para el proyecto | **Retención por tipo de telemetría**, en **Más ajustes** de **Retención de datos** |
| 5 | Días para un tipo de telemetría, para el proyecto | La misma tarjeta |
| 6 | Días para todo lo demás | **Retención predeterminada (días)**, en **Retención de datos** |

- **Los ajustes 1 a 5 son anulaciones de retención.** Forman parte de la [Edición Enterprise](/docs/self-hosted/enterprise), y del plan Scale en OneUptime Cloud. Sin ellas, cada entrada se conserva según el valor predeterminado del proyecto.
- **Un cambio se aplica a la telemetría nueva.** Una entrada conserva la fecha que se le marcó: una retención más corta no la elimina antes, y una más larga no la conserva más tiempo. Las entradas nuevas siguen un cambio en unos cinco minutos.
- **Las excepciones siguen a aquello en lo que se encontraron.** Una excepción se conserva tanto tiempo como el span o el registro del que salió. Las Session Replays tienen su propia retención: consulte [Otros datos con su propia retención](#otros-datos-con-su-propia-retención).
- **Los eventos de seguridad se conservan igual.** Las reglas de detección, Ejecutar sobre eventos pasados y las cacerías solo leen hasta donde se conservan los eventos de seguridad, y lo dicen donde necesitarían más: consulta [Eventos de seguridad](/docs/telemetry/security-events).
- **Retención máxima en todo el servidor.** En una instalación autoalojada, el administrador de la instancia puede configurar **Retención máxima de telemetría (días)** y **Retención predeterminada de telemetría (días)** en Admin Dashboard (con excepciones opcionales por proyecto). Los nuevos registros nunca superan el máximo efectivo, mientras que la configuración guardada permanece intacta.
- **Diez años como máximo.** Ningún ajuste conserva la telemetría más de 3.650 días: OneUptime rechaza un número mayor y cuenta como 3.650 uno que se guardó antes.

## Antes de empezar

- **Un rol que modifique el proyecto.** Propietario del proyecto o Administrador del proyecto cambian la retención del proyecto. La retención de un servicio o recurso requiere el rol que cambia sus demás ajustes.
- **Para las anulaciones, la Edición Enterprise o el plan Scale.** Una instalación autoalojada necesita una licencia Enterprise, y un proyecto de OneUptime Cloud el plan Scale o superior. La retención predeterminada del proyecto existe en todas las ediciones y planes.

## Cambiar la retención del proyecto

:::steps
### Abrir la retención de datos

Vaya a **Ajustes del proyecto → Telemetría y APM → Retención de datos**. **Telemetría y APM** empieza contraído en el menú lateral: haga clic en él para abrirlo. La tarjeta **Retención de datos de telemetría** muestra la **Retención predeterminada (días)**.

### Fijar el número de días

Haga clic en **Editar ajustes de retención**, escriba el número de días, al menos 1, y haga clic en **Guardar cambios**.
:::

El número nuevo se aplica a cada entrada que llega a partir de entonces y no tiene una anulación propia.

## Conservar parte de la telemetría más o menos tiempo

Las anulaciones conservan más tiempo lo que necesita y menos el resto: los registros de error durante un trimestre, por ejemplo, y los de depuración durante unos días.

### Para todo el proyecto

Debajo del valor predeterminado, plegada en **Más ajustes**, la tarjeta **Retención por tipo de telemetría** fija días para cada tipo de telemetría. Haga clic en **Editar anulaciones**, rellene los campos que necesite y deje vacíos los demás:

| Tipo | Campos |
| --- | --- |
| Registros | **Predeterminado de logs (días)**, y un campo para cada gravedad de registro |
| Trazas | **Predeterminado de trazas (días)**, y un campo para cada estado de span: Error, Correcto y Sin establecer |
| Métricas | **Predeterminado de métricas (días)** |
| Perfiles | **Predeterminado de perfiles (días)** |

Un campo vacío recurre al siguiente ajuste del orden de arriba, así que una gravedad sin días propios conserva sus registros según el valor predeterminado de los registros.

### Para un servicio o recurso

Abra la página **Ajustes** del servicio o del recurso y luego **Más ajustes**. Su tarjeta **Retención de datos de telemetría** contiene **Conservar datos de telemetría durante (días)**, un solo número para todo lo que envía, y su tarjeta **Retención por tipo de telemetría** tiene los mismos campos que la del proyecto. Deje un campo vacío para usar los ajustes del proyecto.

Los servicios, los hosts, los clústeres de Kubernetes, los hosts de Docker y Podman, los clústeres de Docker Swarm, Proxmox y Ceph, las cabinas de almacenamiento, los vCenter, las bases de datos, las funciones serverless, los entornos en la nube, las aplicaciones RUM y las flotas IoT tienen todos estas tarjetas. Consulte [Servicios](/docs/telemetry/services#cambiar-un-servicio) para la página **Ajustes** de un servicio.

### Cuando el plan o la licencia ya no incluye anulaciones

- **En una instalación autoalojada**, las anulaciones dejan de aplicarse cuando termina la prueba Enterprise o el periodo de gracia sin una licencia. La telemetría nueva se conserva según el valor predeterminado del proyecto, las tarjetas pasan a ser de solo lectura y no se elimina nada de lo que definió: active una licencia y vuelven a aplicarse. Consulte [Edición Enterprise](/docs/self-hosted/enterprise#cuando-una-licencia-caduca-o-falta).
- **En OneUptime Cloud**, una anulación que dejó definida una prueba o un plan superior sigue aplicándose por debajo del plan Scale, y la telemetría se factura por los días que fija. Puede quitarla en todos los planes: haga clic en **Quitar anulación** bajo la tarjeta de mejora de plan. La del proyecto está en **Más ajustes** de **Retención de datos**, y la de un servicio o recurso, en **Más ajustes** de su página **Ajustes**. Mediante la API, ponga `telemetryRetentionConfig` en `null` y, en un servicio o recurso, también `retainTelemetryDataForDays`. Volver a definir una anulación, también con menos días, requiere el plan Scale.

## Otros datos con su propia retención

| Datos | Se conservan durante | Dónde cambiarlo |
| --- | --- | --- |
| Session Replays | 7 días, salvo que lo cambie | La política de grabación de la aplicación RUM: consulte [Gestionar aplicaciones](/docs/rum/applications#retención-de-la-reproducción-de-sesiones). |
| Registros de monitores, una fila por comprobación | 1 día, salvo que lo cambie | En una instalación autoalojada, **Retención de registros del monitor (días)** en el Admin Dashboard |
| Métricas de monitores, y las métricas que registran los SLO | 30 días, salvo que lo cambie | En una instalación autoalojada, **Retención de métricas del monitor (días)** en el Admin Dashboard |
| [Uso de telemetría](/docs/telemetry/usage), un recuento por recurso, señal y día | 120 días, salvo que lo cambie | En una instalación autoalojada, **Retención del uso de telemetría (días)** en el Admin Dashboard |
| Incidentes y alertas resueltos, con sus cronologías, notas y archivos | Hasta que el proyecto elija una duración | **Incidentes → Ajustes → Retención de datos** y **Alertas → Ajustes → Retención de datos**: consulte [Retención de datos](/docs/incidents/settings#retención-de-datos). En una instalación autoalojada, **Conservar como máximo** en el Admin Dashboard somete todos los proyectos a un límite |
| Registros de notificación: correos electrónicos, SMS, llamadas, notificaciones push, webhooks y mensajes de WhatsApp, Telegram y del espacio de trabajo | 30 días, salvo que lo cambie; 3 días en OneUptime Cloud | En una instalación autoalojada, **Registros de notificación** en el Admin Dashboard |
| Registros de ejecución: ejecuciones de flujos de trabajo, ejecuciones de políticas de guardia y los avisos que enviaron, ejecuciones de canalizaciones de datos y registros de IA | 90 días, salvo que lo cambie; en OneUptime Cloud, 30 días, y 90 para las ejecuciones de canalizaciones de datos | En una instalación autoalojada, **Registros de ejecución** en el Admin Dashboard |
| La comprobación detrás de cada incidente, alerta y cambio de estado de un monitor, tal como la muestra **Ver registros** | Completa durante 90 días, salvo que lo cambie, 90 días en OneUptime Cloud; después, solo su resumen: el código de estado, el tiempo de respuesta y los criterios que cumplió | En una instalación autoalojada, **Comprobaciones completas** en el Admin Dashboard |
| Las tareas de código, las investigaciones de incidentes y alertas y los chats de OneUptime AI, con cada paso que dio la IA | 90 días, salvo que lo cambie, 90 días en OneUptime Cloud, contados desde el último mensaje de una tarea o un chat; lo que sigue en curso se conserva, y también una tarea cuya solicitud de extracción está abierta o cuya corrección fusionada aún se está comprobando en producción | En una instalación autoalojada, **Tareas, investigaciones y chats** en el Admin Dashboard |
| Los cambios de estado de cada monitor, con la comprobación detrás de cada uno, y su feed | Todos, salvo que lo cambie; en OneUptime Cloud, los elementos del feed durante 3 años | En una instalación autoalojada, **Cambios de estado** en el Admin Dashboard |

### Historial de estado de los monitores

El tiempo de actividad, las páginas de estado y los SLO se calculan a partir de los cambios de estado de cada monitor, por lo que todos se conservan hasta que un administrador elige una duración en **Historial de estado de los monitores** en el Admin Dashboard: 400 días, o 2, 3 o 5 años. Después, cada día:

- Cada cambio de estado que terminó hace más tiempo que eso se elimina, con la comprobación que lo originó, y también cada elemento del feed de un monitor más antiguo que eso.
- El estado actual de un monitor y cada cambio que cubre parte de los últimos 90 días siempre se conservan, para que las páginas de estado, los resúmenes de monitores y los grupos de monitores nunca pierdan un día que muestran.
- Cada duración es mayor que los 366 días que un SLO puede mirar hacia atrás, así que un SLO mide lo mismo.
- El tiempo de actividad de un rango que empieza antes del cambio más antiguo conservado cuenta solo el tiempo que cubren los cambios conservados, y la línea de tiempo de estado de un monitor empieza en ese cambio.

## Lo que cuesta la retención

- **En OneUptime Cloud**, la telemetría se factura por GB ingerido, y el precio por GB incluye 15 días de retención. Una retención más larga cuesta proporcionalmente más: 30 días cuestan el doble por GB que 15. Una retención más corta cuesta proporcionalmente menos, pero una retención de menos de 7 días se factura como 7 días. Cada entrada se factura por los días que se conserva: un tipo de telemetría, una gravedad de registro, un estado de span o un servicio que conserve más tiempo cuesta más que el resto, y lo que conserve menos tiempo cuesta menos. Una excepción no cuesta más cuando se conserva más tiempo junto con el registro o el span del que salió. Una anulación que dejó definida una prueba o un plan superior también cuenta, hasta que [la quite](#cuando-el-plan-o-la-licencia-ya-no-incluye-anulaciones). **Ajustes del proyecto → Telemetría y APM → Uso** muestra, día a día, cuánto envió cada servicio y cuánto tiempo se conserva.
- **Si usa autoalojamiento**, la telemetría vive en ClickHouse, y la retención multiplica su disco. Consulte [Dimensionamiento](/docs/installation/sizing#la-retención-y-cómo-afecta-al-almacenamiento).

La telemetría que no necesita no cuesta nada si nunca se guarda: los [Filtros de descarte y reglas de depuración](/docs/telemetry/drop-filters-and-scrub-rules) la descartan al llegar.

## Solución de problemas

:::details Reduje la retención, pero los datos antiguos siguen ahí
Una entrada conserva la fecha de caducidad que se le marcó al llegar. Las entradas guardadas antes del cambio se eliminan en sus propias fechas, y solo las entradas nuevas siguen la nueva retención.
:::

:::details Las tarjetas de anulación muestran una invitación a mejorar el plan
Las anulaciones de retención requieren la Edición Enterprise en una instalación autoalojada, y el plan Scale en OneUptime Cloud. Hasta entonces, todo se conserva según el valor predeterminado del proyecto.
:::

:::details El espacio en disco vuelve un día después de que caduquen los datos
Las entradas caducadas dejan de aparecer en las búsquedas, los gráficos y las listas en cuanto caducan. En el disco, los registros, las métricas, las trazas, las excepciones y los perfiles se eliminan en la primera medianoche siguiente, así que su espacio vuelve hasta un día después.
:::

## Próximos pasos

:::cards
- [Claves de ingesta](/docs/telemetry/ingestion-keys): Envíe telemetría a su proyecto.
- [Filtros de descarte y reglas de depuración](/docs/telemetry/drop-filters-and-scrub-rules): Conserve solo la telemetría que necesita.
- [Servicios](/docs/telemetry/services): Fije la retención propia de un servicio.
- [Edición Enterprise](/docs/self-hosted/enterprise): Lo que aportan las anulaciones de retención.
:::
