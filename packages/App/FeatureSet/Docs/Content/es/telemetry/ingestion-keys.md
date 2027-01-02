# Claves de ingesta

Una clave de ingesta conecta su telemetría con su proyecto. Las aplicaciones, los OpenTelemetry Collectors y los agentes la envían con cada solicitud, y OneUptime archiva sus registros, trazas y métricas en el proyecto al que pertenece la clave. Esta página muestra cómo crear una clave, qué tipo elegir y cómo mantener las claves seguras. Para distinguir una clave de ingesta de una clave de API, consulte [¿Cuál uso?](/docs/introduction/which-one#clave-de-ingesta-o-clave-de-api).

:::cards
- [Crear una clave de ingesta](#crear-una-clave-de-ingesta): Un nombre, un tipo y un secreto que copiar.
- [Servidor, navegador o móvil](#servidor-navegador-o-móvil): Qué tipo de clave necesita un emisor.
- [Proteger una clave de navegador](#proteger-una-clave-de-navegador): Orígenes, un nombre de servicio y un límite.
- [Rotar, desactivar o eliminar una clave](#rotar-desactivar-o-eliminar-una-clave): Qué hacer cuando una clave se filtra.
:::

## Cómo se comprueba una clave

Cada solicitud lleva el secreto de la clave, normalmente en un encabezado `x-oneuptime-token`. OneUptime busca la clave, comprueba que todavía puede enviar y solo entonces acepta los datos en el proyecto de la clave.

```mermaid title="Qué comprueba OneUptime antes de aceptar telemetría"
flowchart TB
    request["Una solicitud con<br/>x-oneuptime-token"] --> known{"¿Conocida,<br/>habilitada y<br/>sin caducar?"}
    known -->|"Sí"| origin{"¿Origen permitido,<br/>si es una clave<br/>de navegador?"}
    origin -->|"Sí"| limit{"¿Bajo su límite?"}
    limit -->|"Sí"| accepted["Aceptada en el<br/>proyecto de la clave"]
    known -->|"No"| refused["Rechazada, con un<br/>estado que dice<br/>por qué"]
    origin -->|"No"| refused
    limit -->|"No"| refused
```

- **La clave decide el proyecto.** Nunca envía un ID de proyecto: los datos enviados con una clave llegan al proyecto al que pertenece la clave.
- **Los cambios llegan a todos los servidores en pocos segundos.** Desactivar una clave, restablecer su secreto o cambiar sus orígenes, su caducidad o su límite surte efecto en todos los servidores en pocos segundos.
- **Una clave puede tener presupuestos propios.** Un presupuesto diario y un límite de frecuencia por segundo para cada señal, dentro de los de su proyecto: consulte [Presupuestos de ingesta](/docs/telemetry/ingestion-budgets).
- **Una clave de servidor es una contraseña.** Quien la tenga puede enviar telemetría a su proyecto. Guárdela en los secretos de sus servidores, nunca en el control de versiones, en una página web ni en una aplicación móvil.

## Servidor, navegador o móvil

Elija el tipo según dónde vaya a vivir la clave. El tipo no se puede cambiar una vez creada la clave.

| | **Servidor** | **Navegador** | **Móvil** |
| --- | --- | --- | --- |
| Para | Aplicaciones, collectors y agentes en máquinas que usted gestiona | Páginas web | Una aplicación de iOS, Android o React Native |
| Envía | Todo tipo de telemetría, a todos los endpoints | Trazas, registros, métricas, Session Replays y [eventos de Sentry](/docs/telemetry/compatible-endpoints#sdk-de-sentry) | Las trazas, los registros y las métricas de esa aplicación, por OTLP/HTTP, y sus Session Replays |
| Es un secreto | Sí: guárdela en sus servidores | No: cualquiera que vea la página puede leerla | No: cualquiera que tenga la aplicación puede copiarla |
| Orígenes | No se comprueban | Solo se aceptan los orígenes de la lista | Se rechaza una solicitud desde una página web |
| Solicitudes por minuto | Sin límite, salvo que usted fije uno | 6.000, salvo que fije otro límite | 6.000, salvo que fije otro límite |

En cualquier otro lugar, OneUptime rechaza una clave de navegador, por ejemplo por gRPC y MQTT, para perfiles, Syslog, Fluent Bit y Fluentd, y para subir source maps, y una clave móvil en todo lo que no sean trazas, registros y métricas OTLP por HTTP o los Session Replays de su aplicación. Para pasar un emisor a otro tipo, cree una clave de ese tipo, cambie el emisor a ella y luego elimine la clave antigua.

## Antes de empezar

- **Un rol que gestione claves de ingesta.** Propietario del proyecto o Administrador del proyecto, o un rol personalizado con el permiso Create Ingestion Key. Los roles de Telemetry no incluyen las claves de ingesta.
- **En OneUptime Cloud, un método de pago.** La telemetría se factura según el uso, así que un proyecto en el plan Free necesita un método de pago antes de poder crear una clave. El cuadro de creación termina entonces con un paso **Facturación** que muestra los precios.

## Crear una clave de ingesta

:::steps
### Abrir las claves de ingesta

Vaya a **Ajustes del proyecto → Telemetría y APM → Claves de ingesta**. **Telemetría y APM** empieza contraído en el menú lateral: haga clic en él para abrirlo. La lista muestra de cada clave su **Nombre**, **Tipo**, **Último uso** y **Descripción**.

### Nombrar la clave y elegir su tipo

Haga clic en **Crear clave de ingesta**. El cuadro empieza con el nombre **Clave de servidor** y el tipo **Servidor**. Elija el **Tipo de clave** y cambie el nombre de la clave según lo que la vaya a usar, por ejemplo `checkout-collector`. Hay una **Descripción** en **Más campos**.

### Añadir los orígenes de una clave de navegador o la aplicación de una clave móvil

Una clave de **Navegador** pide sus **Orígenes permitidos** en el paso siguiente, **Ajustes del navegador**, con su **Nombre de servicio fijado** en **Más campos**. Consulte [Proteger una clave de navegador](#proteger-una-clave-de-navegador). Una clave **Móvil** pide en cambio su **Nombre de servicio fijado** en la primera página: el `service.name` de la aplicación en la que viaja.

### Crear la clave y copiar su secreto

Haga clic en **Crear clave de ingesta**. Se abre la página de la clave: copie su **Clave secreta** y entréguela a sus emisores.
:::

La **Guía de configuración** de cada producto empieza con **Elige una clave de ingesta**, que lista las claves que esa guía puede usar y crea una allí mismo. Los fragmentos de la guía llevan después esa clave.

## Enviar telemetría con la clave

Los emisores ponen el secreto en un encabezado `x-oneuptime-token`:

```text
x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

- Los SDK de OpenTelemetry lo leen de `OTEL_EXPORTER_OTLP_HEADERS`. Consulte el [inicio rápido de OpenTelemetry](/docs/telemetry/open-telemetry#inicio-rápido).
- Por OTLP/gRPC, va en los metadatos `x-oneuptime-token`.
- Un dispositivo MQTT lo envía como su contraseña. Consulte [Dispositivos IoT](/docs/telemetry/iot-devices).
- OneUptime también lee la clave de un encabezado `x-oneuptime-ingestion-key` o `x-oneuptime-service-token`, que envían algunas configuraciones antiguas.

## Proteger una clave de navegador

Una clave de navegador está en su página, donde cualquiera puede copiarla. Todo lo que envía se archiva como una aplicación RUM de navegador, nunca como un host, un clúster, un recurso de la nube, una base de datos o un servicio backend: del recurso que define un emisor, la clave solo conserva lo que una página dice de sí misma, como los atributos `service.*`, `browser.*` y `user_agent.*` y las etiquetas `oneuptime.label.*`. Tampoco un log, un span o un punto de métrica puede decir otra cosa de sí mismo: un atributo como `resource.host.name` u `oneuptime.host.id` se omite. Estos ajustes limitan lo que puede hacer una copia. Cámbielos en la página de la clave con **Editar Clave de ingesta**.

| Ajuste | Qué hace |
| --- | --- |
| **Orígenes permitidos** | Los únicos orígenes desde los que se acepta la clave. Una solicitud desde cualquier otro origen, o sin encabezado `Origin`, se rechaza. Una clave de navegador debe conservar al menos uno. |
| **Nombre de servicio fijado** | Archiva todo lo que la clave envía por OTLP/HTTP bajo esta única aplicación, sea cual sea el `service.name` que haya puesto el emisor. Una copia de la clave solo puede escribir entonces en esa aplicación. Los Session Replays y los eventos de analítica de producto solo se aceptan de un grabador cuyo `appIdentifier` sea este nombre. |
| **Límite de solicitudes por minuto** | El máximo de solicitudes por las que se acepta la clave cada minuto, compartido por todos los visitantes. Una clave de navegador recibe 6.000 si deja el campo vacío. |
| **Caduca el** | La fecha a partir de la cual se rechaza la clave, para que una copia publicada deje de funcionar. |

Un origen es un esquema, un host y un puerto opcional: `https://app.example.com` no cubre `https://app.example.com:8443`. Un `*.` inicial cubre todos los subdominios, pero no el dominio en sí. React Native Session Replay enviado con una clave de navegador lleva una identidad `app://` exacta, que no admite comodines:

```json
[
  "https://app.example.com",
  "https://*.example.com",
  "app://com.example.mobile"
]
```

[Servicios](/docs/telemetry/services#cómo-entra-un-servicio-en-el-catálogo) muestra cómo un nombre fijado decide el servicio. El Runner y el agente de IA del agente de Kubernetes, y los agentes de IA de infraestructura, no se registran con una clave fijada: deles una clave de servidor sin nombre fijado.

## Lo que limita una clave móvil

Una clave móvil viaja dentro de su aplicación, y cualquiera que tenga la aplicación puede copiarla. Estos límites mantienen cada copia en la aplicación para la que se creó:

- **Solo escribe como una aplicación.** Todo lo que envía se archiva con su **Nombre de servicio fijado** como una aplicación RUM móvil, sea cual sea el servicio o el host que indique el emisor. Una copia no puede escribir en sus servicios backend, hosts o clústeres.
- **Solo envía la telemetría de esa aplicación.** Trazas, registros y métricas OTLP por HTTP, y los Session Replays de la aplicación desde su grabador de React Native, con el **Nombre de servicio fijado** de la clave como `appIdentifier`. Se rechaza por gRPC y MQTT, para Session Replays de otra aplicación, perfiles y source maps, en cualquier otro endpoint y desde cualquier página web.
- **Tiene un límite de frecuencia.** 6.000 solicitudes por minuto para todas las copias juntas, salvo que fije su **Límite de solicitudes por minuto**.
- **Puede detenerla.** Desactive **Habilitado** o fije **Caduca el**, y cada copia se rechaza en segundos.

Lo que no puede impedir: quien tenga su aplicación aún puede enviar trazas, registros, métricas y Session Replays inventados para esa aplicación, hasta el límite de la clave, hasta que la desactive o caduque. Rote la clave con cada versión, para que una copia antigua deje de funcionar con su versión.

## Rotar, desactivar o eliminar una clave

La página de una clave muestra su **Estado**, su **Clave secreta** tras **Haz clic para mostrar**, y su **Usado por última vez el**: la última vez que OneUptime aceptó datos enviados con ella.

| Para | Haga esto | Lo que ven los emisores |
| --- | --- | --- |
| Detener una clave al momento, y poder deshacerlo | Haga clic en **Editar Clave de ingesta**, abra **Acceso y límites** y desactive **Habilitado**. El estado indica **Deshabilitado: se rechaza la telemetría**. | `422` hasta que vuelva a activarla. Un grabador de Session Replay recibe `403` y se detiene |
| Sustituir un secreto filtrado | Haga clic en **Restablecer clave secreta** y confirme. La clave conserva sus ajustes y recibe un secreto nuevo. | `401` hasta que envíen el secreto nuevo |
| Detener una clave para siempre | Haga clic en **Eliminar Clave de ingesta** al final de su página. | `401` |

Para cambiar un secreto sin perder datos, cree una segunda clave, pase sus emisores a ella y elimine la clave antigua cuando su **Usado por última vez el** deje de moverse. **Usado por última vez el** se actualiza cada pocos minutos, no en cada solicitud.

## Solución de problemas

Una solicitud rechazada recibe un estado y una frase que dice por qué.

La página de la clave también lleva la cuenta: **Telemetría rechazada** muestra lo que se rechazó de la clave en los últimos 30 días, por qué, en qué endpoint, cuántas solicitudes y cuándo. Una clave que falta o está mal escrita no pertenece a ningún proyecto, así que nada la cuenta.

| Respuesta | Qué significa |
| --- | --- |
| `401` con `Missing ingestion token` | La solicitud no lleva clave. Envíela en `x-oneuptime-token`. |
| `401` con `Invalid ingestion token` | Ninguna clave tiene este secreto: se escribió mal, se restableció o se eliminó. |
| `401` con `This telemetry ingestion key expired.` | Su **Caduca el** ya pasó. Fije una fecha posterior o use otra clave. |
| `402` con `Add a payment method` | En OneUptime Cloud, el proyecto está en el plan Free y aún no tiene método de pago. |
| `422` con `This telemetry ingestion key has been disabled.` | Alguien desactivó **Habilitado**. |
| `422` con `A browser ingestion key cannot be used for` | Una clave de navegador llegó a un endpoint que solo acepta claves de servidor. |
| `422` con `did not send an Origin header` | Una clave de navegador se envió desde fuera de un navegador. Use una clave móvil en una aplicación móvil, y una clave de servidor en cualquier otro lugar. |
| `422` con `A mobile ingestion key cannot be used for` | Una clave móvil llegó a un endpoint que no es de trazas, registros y métricas OTLP por HTTP ni de Session Replay, como gRPC o perfiles. |
| `403` con `A mobile ingestion key can send session replays only` | Una clave móvil envió la grabación de una página web, o la de otra aplicación. Dé al grabador de React Native el **Nombre de servicio fijado** de la clave como `appIdentifier`. |
| `403` con `This browser ingestion key can send session replays and product analytics events only` | Se usó una clave de navegador con **Nombre de servicio fijado** para grabar otra aplicación. Dé al grabador ese nombre como `appIdentifier`, o envíe con una clave de la aplicación que graba. |
| `422` con `A mobile ingestion key cannot be used from a web page` | Una clave móvil se envió desde un navegador. Use una clave de navegador en una página web. |
| `422` con `is not allowed for this browser ingestion key` | El origen de la página no está en **Orígenes permitidos**. |
| `422` con `is pinned to a single service` | Se usó una clave con **Nombre de servicio fijado** para registrar un agente. Use una clave de servidor sin nombre fijado. |
| `429` con `Too many telemetry requests for this ingestion key` | La clave alcanzó su **Límite de solicitudes por minuto**. Los exportadores reintentan tras el tiempo de `Retry-After`. |

Un grabador de Session Replay recibe `403` donde esta tabla dice `422`, tanto para las grabaciones como para los eventos de analítica de producto, y se detiene. Para las demás respuestas que puede recibir un exportador OTLP, consulte [Respuestas](/docs/telemetry/open-telemetry#respuestas).

:::details Siguen llegando datos después de desactivar la clave
Cada servidor de OneUptime comprueba al menos una vez por segundo si una clave ha cambiado, así que un cambio llega a todos en pocos segundos y las solicitudes posteriores se rechazan. Mientras un servidor no puede acceder a la caché de OneUptime, puede seguir usando lo que sabía de la clave durante un minuto como máximo. Un cliente MQTT que se conectó con la clave queda desconectado en pocos segundos.
:::

:::details Una clave de navegador funciona en mi portátil pero no en producción
Un origen incluye su esquema y su puerto. `http://localhost:3000` y `https://app.example.com` son orígenes distintos: incluya cada uno desde el que se sirve la página.
:::

:::details Usado por última vez el sigue diciendo Nunca
Nada ha enviado datos con esta clave desde que OneUptime empezó a registrar su uso. Compruebe que sus emisores tienen el secreto de esta clave y que sus solicitudes llegan a OneUptime.
:::

## Próximos pasos

:::cards
- [OpenTelemetry](/docs/telemetry/open-telemetry): Envíe trazas, métricas y registros con su clave.
- [Servicios](/docs/telemetry/services): Vea los servicios bajo los que se archiva su telemetría.
- [Retención de datos](/docs/telemetry/data-retention): Decida cuánto tiempo se conservan los datos.
- [Filtros de descarte y reglas de depuración](/docs/telemetry/drop-filters-and-scrub-rules): Descarte o enmascare datos antes de que se guarden.
- [Presupuestos de ingesta](/docs/telemetry/ingestion-budgets): Limite cuánto puede enviar cada clave en un día.
:::
