# Monitor de API

Un monitor de API llama a un endpoint HTTP según una programación, con el método, los encabezados y el cuerpo que usted elija, y comprueba lo que vuelve: el código de estado, el tiempo de respuesta, los encabezados y el cuerpo. Úselo para endpoints REST, JSON y GraphQL, comprobaciones de salud y cualquier llamada de la que dependan sus usuarios.

> [!TIP]
> ¿Eres nuevo? Sigue primero la guía: [Saber cuándo tu sitio web o tu API deja de funcionar](/docs/guides/website-down).

:::cards
- [Crear el monitor](#crear-un-monitor-de-api): Seis pasos en el panel.
- [Opciones de configuración](#opciones-de-configuración): Método, encabezados, cuerpo, redirecciones, certificados, tiempos de espera y reintentos.
- [Criterios de monitoreo](#criterios-de-monitoreo): Qué cuenta como disponible o caído, desde el principio.
- [Solución de problemas](#solución-de-problemas): Cuando falla una comprobación que debería pasar.
:::

## Cómo funciona

En cada comprobación, una sonda envía la solicitud, sigue las redirecciones y registra el código de estado, el tiempo de respuesta, los encabezados y el cuerpo. Una solicitud que falla, agota el tiempo de espera, responde con un estado `4xx` o `5xx`, o tarda más de 10 segundos se vuelve a intentar, hasta el número de reintentos que permita. No ocurre si los criterios del monitor aceptan esa respuesta tal como es. Después, OneUptime pasa el resultado por los criterios del monitor.

```mermaid title="Una comprobación de una API"
sequenceDiagram
    participant P as Sonda
    participant A as Su API
    participant O as OneUptime
    P->>A: Solicitud con su método,<br/>encabezados y cuerpo
    A-->>P: Código de estado,<br/>encabezados y cuerpo
    Note over P: Reintenta un fallo,<br/>un 4xx o 5xx,<br/>o una respuesta<br/>más lenta que 10 s
    P->>O: Resultado de la comprobación
    O->>O: Comprobar los criterios,<br/>de arriba abajo
```

La sonda comprueba el certificado de la API como lo hace un navegador, incluido si su emisor lo ha revocado. Un certificado revocado hace fallar la comprobación igual que uno caducado: el monitor pasa a sin conexión y la causa del fallo indica que el certificado fue revocado. **Permitir certificados autofirmados** desactiva estas comprobaciones para el nombre de host del propio monitor.

Una sonda que ha perdido su propia conexión de red no informa de ningún resultado, así que no puede marcar su API como sin conexión.

## Antes de empezar

- **Un rol que pueda crear monitores**: Propietario del proyecto, Administrador del proyecto, Miembro del proyecto, Administrador de monitores o Miembro de monitores, o un rol personalizado con el permiso Create Monitor.
- **Una sonda que pueda llegar a la API.** Las sondas predeterminadas de su proyecto se eligen para cada monitor nuevo. Si un cortafuegos protege la API, permita las [direcciones IP de las sondas de OneUptime Cloud](/docs/configuration/ip-addresses). Las comprobaciones llevan el `User-Agent` `OneUptime-Probe/<version>`, salvo que el monitor defina uno propio, así que un filtro de bots puede dejarlas pasar por el nombre `OneUptime-Probe`. Cualquier cliente puede enviar ese nombre, así que guíate por las direcciones donde las conozcas. Una API en una red privada necesita una [sonda personalizada](/docs/probe/custom-probe) dentro de esa red, con permiso para llegar a direcciones privadas: consulte [Acceso a red privada](/docs/self-hosted/private-network-access).
- **Credenciales como secretos de monitor.** Si la API necesita una clave o un token, guárdelo primero como [secreto de monitor](/docs/monitor/monitor-secrets), para que el monitor solo contenga una referencia a él.

## Crear un monitor de API

:::steps
### Empezar un monitor nuevo

Vaya a **Monitores** y haga clic en **Crear monitor**. En **Tipo de monitor**, elija **API**.

### Introducir la solicitud

En **URL de API**, introduzca la URL completa del endpoint, como `https://api.example.com/health`.

### Ponerle nombre

El **Nombre** se rellena con lo que introdujo, por ejemplo `api.example.com/health`. Consérvelo o introduzca uno propio, como `Orders API`, y haga clic en **Siguiente**.

### Probarlo

En **Destino del monitor**, elija el **Tipo de solicitud de API** (**GET** salvo que lo cambie). Para añadir encabezados o un cuerpo, abra **Más campos** y rellene **Encabezados de la solicitud** y **Cuerpo de la solicitud**. Haga clic en **Probar monitor**: la prueba empieza en una sonda que comprueba el monitor. Si quiere, elija otra en **Seleccionar sonda** y luego haga clic en **Ejecutar prueba**. **Resultado de la prueba del monitor** muestra lo que respondió la API. También dice qué criterio cumple la respuesta y qué vendría después: el estado, el incidente o la alerta, y a quién se avisa.

### Revisar los criterios

**Criterios** empieza con los [criterios predeterminados](#criterios-predeterminados): sin conexión cuando la API no responde o responde con un error, en línea con cualquier estado `2xx` o `3xx`. Para comprobar también lo que devuelve la API, añada un filtro y haga clic en **Siguiente**.

### Elegir sondas y crear

Conserve o cambie las **Sondas** y el **Intervalo de monitoreo** (empieza en **Cada 5 minutos**), y haga clic en **Crear monitor**. Se abre la página del monitor.
:::

## Opciones de configuración

### URL de API

El endpoint al que se llama, como URL completa con su esquema, como `https://api.example.com/v1/health`. Puede poner un [secreto de monitor](/docs/monitor/monitor-secrets) en la URL como `{{monitorSecrets.NAME}}`. El error de una comprobación fallida nombra la URL solo por su esquema, su host y su puerto, como `https://api.example.com`, así que el secreto nunca se muestra.

### Marcadores de URL dinámicos

Cuando un CDN o un proxy de caché está delante de la API, una sonda puede recibir la respuesta de la caché en lugar de su servidor. Para saltarse la caché, añada un marcador a la URL; la sonda lo sustituye por un valor nuevo en cada comprobación.

| Marcador | Se sustituye por | Valor de ejemplo |
| --- | --- | --- |
| `{{timestamp}}` | La hora Unix actual, en segundos | `1719500000` |
| `{{random}}` | Una cadena aleatoria y única de 32 caracteres hexadecimales | `3f2b8c1d9e7a4b6c8d0e1f2a3b4c5d6e` |

Una URL con un marcador:

```text
https://api.example.com/health?cb={{timestamp}}
```

Lo que la sonda solicita en dos comprobaciones separadas por cinco minutos:

```text
https://api.example.com/health?cb=1719500000
https://api.example.com/health?cb=1719500300
```

Use `{{random}}` de la misma manera: `https://api.example.com/health?nocache={{random}}`.

### Tipo de solicitud de API

El método HTTP que se envía. **GET** es el predeterminado; los otros son **POST**, **PUT**, **PATCH**, **DELETE** y **HEAD**. Si una solicitud **HEAD** recibe un estado `4xx` o `5xx`, la sonda la repite como `GET`. Cuando un servidor responde a `HEAD` con `405` o `501`, ese monitor envía `GET` directamente durante la hora siguiente.

### Más campos

Estos ajustes están plegados en **Más campos**. El encabezado plegado los enumera y muestra cuáles ha cambiado.

| Campo | Predeterminado | Qué hace |
| --- | --- | --- |
| **Encabezados de la solicitud** | Ninguno | Los encabezados que se envían, como pares de nombre y valor. Haga clic en **Añadir Encabezado de la solicitud** para cada uno. |
| **Formato del cuerpo de la solicitud** | **JSON** | Cómo se lee el cuerpo. **JSON** acepta cualquier valor JSON, como un objeto, un array, una cadena o un número. **Texto** acepta todo lo demás, como XML para un endpoint SOAP, texto sin formato o campos de formulario escritos como `a=1&b=2`, y nunca se lee como JSON. |
| **Cuerpo de la solicitud** | Ninguno | El cuerpo que se envía, normalmente con **POST**, **PUT** o **PATCH**. Se envía exactamente como lo escribe: un cuerpo **JSON** como `application/json` y un cuerpo **Texto** como `text/plain`, salvo que defina un `Content-Type` en **Encabezados de la solicitud**. Con `application/x-www-form-urlencoded` o `multipart/form-data`, un objeto **JSON** se envía como campos de formulario. |
| **No seguir redirecciones** | Desactivado | Juzgar la primera respuesta en lugar de seguir las redirecciones. Consulte [más abajo](#no-seguir-redirecciones). |
| **Permitir certificados autofirmados** | Desactivado | Omitir la validación del certificado TLS para el propio nombre de host del monitor. |
| **Usar certificado de cliente (mTLS)** | Desactivado | Presentar un certificado de cliente y una clave privada. Consulte [Certificado de cliente (mTLS)](#certificado-de-cliente-mtls). |
| **Tiempo de espera de la solicitud (segundos)** | `60` | Cuánto esperar cada intento. El máximo es de 60 segundos. |
| **Reintentos en caso de fallo** | El predeterminado de la sonda, normalmente `3` | Cuántas veces reintentar un intento fallido. El máximo es 3. Consulte [Reintentos y tiempos de espera](#reintentos-y-tiempos-de-espera). |

Los encabezados y el cuerpo de la solicitud pueden usar [secretos de monitor](/docs/monitor/monitor-secrets), por ejemplo un encabezado `Authorization` con el valor `Bearer {{monitorSecrets.ApiKey}}`. En un cuerpo **JSON**, un secreto entre comillas, como en `{"password": "{{monitorSecrets.Password}}"}`, se escapa para su cadena, así que un valor con un `"`, una `\` o un salto de línea sigue siendo una sola cadena. Un secreto fuera de las comillas, como en `[{{monitorSecrets.Ids}}]`, se escribe tal cual, igual que cualquier secreto de un cuerpo **Texto**.

#### No seguir redirecciones

De forma predeterminada, la sonda sigue las redirecciones (`301`, `302`, `303`, `307` y `308`), hasta 10, y juzga la respuesta en la que termina. Active **No seguir redirecciones** para juzgar en su lugar la propia respuesta de redirección. Los [criterios predeterminados](#criterios-predeterminados) cuentan una respuesta de redirección como en línea.

Cuando sigue una redirección:

- Un `303`, o un `301` o `302` que responde a un `POST`, convierte la solicitud en un `GET` sin cuerpo, como hacen los navegadores.
- Sus encabezados de solicitud solo van al origen propio de la URL (el mismo esquema, host y puerto). Una redirección a otro origen se envía sin ellos.
- Una redirección a otro origen hace fallar la comprobación si la solicitud todavía tiene un cuerpo, o un método distinto de `GET` o `HEAD`.
- **Permitir certificados autofirmados** sigue las redirecciones que se quedan en el propio nombre de host del monitor. Una redirección a otro nombre de host se verifica como siempre.

#### Certificado de cliente (mTLS)

Si la API exige TLS mutuo, active **Usar certificado de cliente (mTLS)** y rellene:

| Campo | Qué introducir |
| --- | --- |
| **Certificado de cliente (PEM)** | El certificado de cliente codificado en PEM que se presenta. |
| **Clave privada de cliente (PEM)** | La clave privada correspondiente, codificada en PEM. |
| **Frase de contraseña de la clave privada de cliente** | Opcional. La frase de contraseña, solo si la clave privada está cifrada. |

Equivale a las opciones `--cert` y `--key` de curl:

```bash
curl --cert client.crt --key client.key https://api.example.com/health
```

Para mantener la clave fuera de los ajustes del monitor, guarde el certificado y la clave como [secretos de monitor](/docs/monitor/monitor-secrets) e introduzca `{{monitorSecrets.NAME}}` en estos campos. Los secretos se rellenan en el servidor, y sus valores nunca aparecen en el panel.

El certificado de cliente solo se presenta mientras la solicitud se mantiene en el origen de la URL. Tras una redirección a otro origen, la sonda continúa sin él.

#### Reintentos y tiempos de espera

**Reintentos en caso de fallo** cuenta los reintentos _después_ del primer intento, así que `0` ejecuta la comprobación una vez y `2` hasta tres veces. Si se deja en blanco, usa el valor predeterminado de la sonda: 3, a menos que `PROBE_MONITOR_RETRY_LIMIT` de la sonda indique otra cosa. La sonda espera un segundo entre intentos. Una comprobación debe caber en el 90 % del intervalo de monitoreo: cada intento recibe el **Tiempo de espera de la solicitud (segundos)** completo, o el tiempo que queda cuando es menor, y un intento fallido solo se reintenta cuando queda tiempo para otro igual de largo. Un monitor que se comprueba cada minuto, con el valor predeterminado de 60 segundos, recibe un solo intento de 54 segundos cuando nada responde.

Estos fallos se reintentan: errores de conexión, tiempos de espera agotados, respuestas `4xx` y `5xx`, y respuestas más lentas que 10 segundos. Estos no, porque reintentar no los cambia: una URL no válida o bloqueada, más de 10 redirecciones y una respuesta de más de 512 KiB. Tampoco un estado `4xx` o `5xx` que sus criterios cuentan como en línea, como el `401` de una página tras un inicio de sesión o el `404` de una dirección que debe seguir sin existir. Una respuesta más lenta que 10 segundos solo se reintenta cuando un criterio lee el tiempo de respuesta.

## Criterios de monitoreo

Los criterios deciden cuándo la API cuenta como en línea, degradada o sin conexión, y si eso declara un incidente o crea una alerta. Cada criterio comprueba uno o más filtros:

| Filtro | Condiciones | Qué comprueba |
| --- | --- | --- |
| **En línea** | **Verdadero**, **Falso** | Si la API respondió, sea cual sea el código de estado. |
| **Código de estado de respuesta** | **Igual a**, **Distinto de**, **Mayor que**, **Menor que**, **Mayor o igual que**, **Menor o igual que** | El código de estado HTTP. |
| **Tiempo de respuesta (en ms)** | **Mayor que**, **Menor que**, **Mayor o igual que**, **Menor o igual que** | Cuánto tardó la solicitud, redirecciones incluidas. |
| **Cuerpo de la respuesta** | **Contiene**, **No contiene** | Texto en el cuerpo de la respuesta. La coincidencia distingue mayúsculas y minúsculas. |
| **Encabezado de respuesta** | **Contiene**, **No contiene** | Si la respuesta tiene un encabezado con este nombre. Escriba el nombre en minúsculas, como `x-request-id`. |
| **Valor del encabezado de respuesta** | **Contiene**, **No contiene** | Si un encabezado tiene exactamente este valor, comparado en minúsculas, como `application/json`. |
| **Expresión de JavaScript** | **Se evalúa como verdadero** | Una expresión sobre la respuesta. Consulte [Expresiones JavaScript](/docs/monitor/javascript-expression). |
| **Tiempo de espera de la solicitud agotado** | **Verdadero**, **Falso** | Si la solicitud agotó el tiempo de espera en todos los intentos. |

Una respuesta JSON se comprueba en su forma compacta, sin espacios entre claves y valores. Para encontrar `"status": "ok"` con **Cuerpo de la respuesta**, introduzca `"status":"ok"`.

**Añadir criterios** añade un criterio que ya lleva el nombre de su filtro, por ejemplo _Response Time (in ms) is above 3000_. El nombre cambia con los filtros hasta que escribe uno propio. La descripción es opcional: para añadirla, abra los **Ajustes** del criterio.

Con dos o más filtros, **Condición de coincidencia** decide si deben coincidir **Todos** o basta con **Cualquiera**. Las **Acciones** de un criterio deciden qué hace: cambiar el estado del monitor, crear una alerta, declarar un incidente, o varias de estas cosas.

### Criterios predeterminados

Un monitor de API nuevo empieza con dos criterios, así que funciona sin cambiar nada:

- **Sin conexión** — la API no responde, o responde con un código de estado de `400` o superior (o inferior a `200`). El monitor se marca como **Sin conexión** y se crea un incidente. El incidente se resuelve solo cuando la API vuelve.
- **En línea** — la API responde con cualquier código de estado `2xx` o `3xx`, como `200`, `201`, `202` o `204`. El monitor se marca como **Operativo**.

En la lista de criterios llevan el nombre del monitor: «Comprobar si _nombre del monitor_ está sin conexión» y «Comprobar si _nombre del monitor_ está en línea».

Así que un endpoint que responde `201 Created` o `204 No Content` cuenta como disponible. Si para usted solo un código de estado significa que está sano, cambie ambos criterios en la página **Configuración → Criterios** del monitor: por ejemplo **Código de estado de respuesta** / **Igual a** / `200` en el criterio en línea y **Distinto de** / `200` en el de sin conexión, en lugar de los dos filtros de código de estado que tiene cada uno. Para comprobar también lo que devuelve la API, añada un filtro **Cuerpo de la respuesta** o **Expresión de JavaScript** al criterio de sin conexión.

Los criterios se comprueban de arriba abajo, y el primero que coincide decide qué ocurre.

Cuando ninguno coincide, el monitor vuelve a su estado predeterminado: **Operativo**, salvo que elija otro en **Más campos**, debajo de los criterios. El encabezado plegado de **Más campos** muestra qué estado es.

Los monitores creados antes de que OneUptime cambiara estos valores predeterminados conservan los criterios con los que se crearon, que solo cuentan `200` como en línea. Los monitores creados mediante la API o Terraform usan los criterios que usted envía.

### Evaluar durante un periodo de tiempo

**Evaluar estos criterios durante un periodo de tiempo** es una casilla debajo de un filtro, disponible para **En línea**, **Código de estado de respuesta**, **Tiempo de respuesta (en ms)**, **Cuerpo de la respuesta**, **Encabezado de respuesta**, **Valor del encabezado de respuesta**, **Expresión de JavaScript** y **Tiempo de espera de la solicitud agotado**. Actívela para juzgar una ventana de comprobaciones anteriores en lugar de la última: elija una agregación en **Evaluar** y una ventana, de 2 minutos a 24 horas, en **En el último período de**.

| Agregación | Coincide cuando |
| --- | --- |
| **Promedio**, **Suma**, **Valor máximo**, **Valor mínimo**, **Percentil** | Esa cifra, en la ventana, cumple la condición, como el tiempo de respuesta p95. Solo filtros numéricos. |
| **Todos los valores** | Cada comprobación de la ventana cumple la condición. |
| **Cualquier valor** | Al menos una comprobación de la ventana cumple la condición. |
| **Recuento**, **Porcentaje**, **Cambios de estado** | Cuántas comprobaciones cumplieron la condición, su proporción o cuántas veces pasaron de cumplirla a no cumplirla se compara con el número definido debajo. |
| **Comprobación anterior** | Esta comprobación, comparada con la comprobación anterior de la sonda según **Cambio respecto a la comprobación anterior**: un tiempo de respuesta más de un 50 % por encima, por ejemplo. Un filtro verdadero o falso coincide en la comprobación que empezó a cumplir la condición. |

La opción **Todos los valores** solo coincide cuando la ventana está realmente cubierta por datos. Un monitor recién creado, o uno cuyas comprobaciones dejaron de registrarse, no tiene historial suficiente para decir nada de los últimos N minutos, así que el criterio espera en lugar de coincidir con la única lectura que tiene. **Cualquier valor** es el ajuste para «avísame en cuanto una sola comprobación supere el umbral» y sigue disparándose de inmediato.

Un cuerpo, un encabezado, un valor de encabezado o una expresión no es un número que OneUptime registre, así que para esos filtros y para **Tiempo de espera de la solicitud agotado** registra si el filtro coincidió en cada comprobación, y juzga la ventana a partir de ese registro con **Todos los valores** o **Cualquier valor**. También puede contarlo con **Recuento**, **Porcentaje** o **Cambios de estado**. Así es como un monitor supera un reinicio. Una aplicación que está arrancando puede responder `200` con una página provisional como `Application starting...`; con **Todos los valores**, un filtro **Cuerpo de la respuesta** que busca el título de la aplicación solo deja el monitor fuera de línea cuando la página provisional ha durado toda la ventana. Con **Comprobación anterior**, el filtro coincide en la comprobación en la que empezó a coincidir.

Elija una ventana más larga que el intervalo de supervisión, para que contenga varias comprobaciones: un monitor que se comprueba cada 5 minutos tiene una sola comprobación en cualquier ventana de 5 minutos.

**Si no hay datos** decide qué ocurre mientras la ventana no puede respaldar el criterio:

| Opción | Qué ocurre | Úsela para |
| --- | --- | --- |
| **Ignore** (predeterminado) | El criterio no coincide. | Alertas de umbral normales. |
| **Disparador** | Los datos que faltan cuentan como el problema. | Comprobaciones en las que el silencio es en sí un fallo. |
| **Treat As Zero** | La ventana se compara como un único cero. | Contadores en los que la ausencia de eventos significa realmente cero. |

### Criterios de ejemplo

| Objetivo | Filtro | Condición | Valor |
| --- | --- | --- | --- |
| Marcar la API como degradada cuando es lenta | **Tiempo de respuesta (en ms)** | **Mayor que** | `1000` |
| Sin conexión cuando la comprobación de salud informa de un problema | **Cuerpo de la respuesta** | **No contiene** | `"status":"ok"` |
| Lo mismo, leído del JSON analizado | **Expresión de JavaScript** | **Se evalúa como verdadero** | `"{{responseBody.status}}" !== "ok"` |
| Aceptar solo `201` de un `POST` | **Código de estado de respuesta** | **Igual a** | `201` |

Para superar un reinicio, active **Evaluar estos criterios durante un periodo de tiempo** en el filtro del cuerpo de la respuesta y elija **Todos los valores** durante 15 minutos.

## Solución de problemas

:::details La API responde a mis solicitudes, pero el monitor está sin conexión
La sonda recibió una respuesta distinta a la suya. La causa raíz del incidente, y **Registros de monitoreo** en el monitor, muestran lo que vio la sonda. Compruebe que la sonda envía lo que la API espera: el método, el encabezado `Authorization`, el cuerpo. Un cortafuegos o un limitador de tasa delante de la API también puede bloquear las sondas: permita las [direcciones IP de las sondas de OneUptime Cloud](/docs/configuration/ip-addresses). Un filtro de bots también puede dejar pasar las comprobaciones por el `User-Agent` que llevan, `OneUptime-Probe/<version>`.
:::

:::details El monitor envía `{{monitorSecrets.NAME}}` literalmente
El monitor no puede usar el secreto, o el nombre no coincide. Consulte [Secretos del monitor](/docs/monitor/monitor-secrets) para saber quién puede usar un secreto.
:::

:::details La comprobación falla con «unsafe cross-origin redirect»
La API redirigió una solicitud con un cuerpo, o con un método distinto de `GET` o `HEAD`, a otro origen, y la sonda no reenvía esas solicitudes. Apunte el monitor a la URL a la que redirige la API, o active **No seguir redirecciones** y compruebe la propia redirección.
:::

:::details La comprobación falla con «Remote response exceeded the allowed size.»
La sonda lee como máximo 512 KiB de una respuesta, y esta es más grande. Llame a un endpoint que devuelva menos, por ejemplo con un tamaño de página menor.
:::

:::details La comprobación falla con «El cuerpo de la solicitud no es un JSON válido, así que la solicitud no se envió.»
El cuerpo no es JSON una vez rellenados sus [secretos de monitor](/docs/monitor/monitor-secrets), así que la sonda no envió la solicitud. Corrija el cuerpo en **Más campos**, o el valor de un secreto fuera de las comillas, que se escribe tal cual. Para enviar un cuerpo que no sea JSON, como XML o campos de formulario, ponga **Formato del cuerpo de la solicitud** en **Texto**.
:::

:::details La comprobación dice que la sonda es demasiado antigua para enviar el cuerpo de la solicitud
El cuerpo del monitor es un array JSON, un único valor o **Texto**, y la sonda personalizada que lo comprueba ejecuta una versión más antigua, que solo envía un objeto JSON, así que la comprobación no se ejecutó en ella. El formulario del monitor y la página de la sonda nombran una sonda así. [Actualice la sonda](/docs/probe/custom-probe#actualizar-una-sonda) a la última versión o compruebe el monitor desde otra sonda.
:::

## Próximos pasos

:::cards
- [Expresiones JavaScript](/docs/monitor/javascript-expression): Comprobar campos profundos de una respuesta JSON.
- [Secretos del monitor](/docs/monitor/monitor-secrets): Mantener las claves de API y los tokens fuera de los ajustes del monitor.
- [Monitor de sitio web](/docs/monitor/website-monitor): Comprobar una página web en lugar de un endpoint.
- [Plantillas de incidentes y alertas](/docs/monitor/incident-alert-templating): Poner detalles de la respuesta en los títulos de incidentes y alertas.
:::
