# Monitor de sitio web

Un monitor de sitio web comprueba que una página web responde. En cada comprobación, una sonda solicita la URL de la página, y el monitor pasa a sin conexión y declara un incidente cuando la página no responde o responde con un error. Para llamar a un endpoint con un método, encabezados o un cuerpo, use en su lugar un [monitor de API](/docs/monitor/api-monitor).

> [!TIP]
> ¿Eres nuevo? Sigue primero la guía: [Saber cuándo tu sitio web o tu API deja de funcionar](/docs/guides/website-down).

:::cards
- [Crear el monitor](#crear-un-monitor-de-sitio-web): Seis pasos en el panel.
- [Opciones de configuración](#opciones-de-configuración): Marcadores de URL, redirecciones, certificados, tiempos de espera y reintentos.
- [Criterios de monitoreo](#criterios-de-monitoreo): Qué cuenta como disponible o caído, desde el principio.
- [Solución de problemas](#solución-de-problemas): Cuando el monitor y su navegador no coinciden.
:::

## Cómo funciona

En cada comprobación, una sonda solicita la URL, sigue las redirecciones y registra lo que volvió: el código de estado, el tiempo de respuesta, los encabezados y, cuando un criterio lo necesita, el cuerpo. Una solicitud que falla, agota el tiempo de espera, responde con un estado `4xx` o `5xx`, o tarda más de 10 segundos se vuelve a intentar, hasta el número de reintentos que permita. No ocurre si los criterios del monitor aceptan esa respuesta tal como es. Después, OneUptime pasa el resultado por los criterios del monitor.

```mermaid title="Una comprobación de un sitio web"
flowchart TB
    subgraph probe["En la sonda"]
        direction TB
        request["Solicitar la URL"] --> answer{"¿Respuesta rápida<br/>por debajo de 400?"}
        answer -->|"No, quedan reintentos"| request
    end
    answer -->|"Sí, o sin reintentos"| criteria{"Criterios,<br/>de arriba abajo"}
    criteria -->|"Sin respuesta, 4xx o 5xx"| down["Sin conexión, incidente declarado"]
    criteria -->|"2xx o 3xx"| up["Operativo"]
```

Cuando ninguno de los criterios del monitor lee el cuerpo de la respuesta (un filtro **Cuerpo de la respuesta** o **Expresión de JavaScript**), la sonda envía una solicitud `HEAD` en lugar de un `GET`, y la repite como `GET` si el servidor rechaza `HEAD`. Los registros de acceso de su servidor pueden mostrar cualquiera de las dos. Cuando un servidor responde a `HEAD` con `405` o `501`, ese monitor envía `GET` directamente durante la hora siguiente. Un monitor cuyos criterios solo cuentan como en línea un estado de error, como el `401` de una página tras un inicio de sesión, envía siempre `GET`.

La sonda comprueba el certificado del sitio como lo hace un navegador, incluido si su emisor lo ha revocado. Un certificado revocado hace fallar la comprobación igual que uno caducado: el monitor pasa a sin conexión y la causa del fallo indica que el certificado fue revocado. **Permitir certificados autofirmados** desactiva estas comprobaciones para el nombre de host del propio monitor.

Una sonda que ha perdido su propia conexión de red no informa de ningún resultado, así que no puede marcar su sitio como sin conexión.

## Antes de empezar

- **Un rol que pueda crear monitores**: Propietario del proyecto, Administrador del proyecto, Miembro del proyecto, Administrador de monitores o Miembro de monitores, o un rol personalizado con el permiso Create Monitor.
- **Una sonda que pueda llegar al sitio.** Las sondas predeterminadas de su proyecto se eligen para cada monitor nuevo. Si un cortafuegos protege el sitio, permita las [direcciones IP de las sondas de OneUptime Cloud](/docs/configuration/ip-addresses). Las comprobaciones llevan el `User-Agent` `OneUptime-Probe/<version>`, así que un filtro de bots puede dejarlas pasar por el nombre `OneUptime-Probe`. Cualquier cliente puede enviar ese nombre, así que guíate por las direcciones donde las conozcas. Un sitio en una red privada necesita una [sonda personalizada](/docs/probe/custom-probe) dentro de esa red, con permiso para llegar a direcciones privadas: consulte [Acceso a red privada](/docs/self-hosted/private-network-access).

## Crear un monitor de sitio web

:::steps
### Empezar un monitor nuevo

Vaya a **Monitores** y haga clic en **Crear monitor**. En **Tipo de monitor**, elija **Sitio web**.

### Introducir la URL

En **URL del sitio web**, introduzca la dirección completa de la página, incluido `https://`, como `https://example.com`.

### Ponerle nombre

El **Nombre** se rellena con lo que introdujo, por ejemplo `example.com`. Consérvelo o introduzca uno propio, como `Marketing site`, y haga clic en **Siguiente**.

### Probarlo

Para cambiar las redirecciones, los certificados, el tiempo de espera o los reintentos, abra **Más campos** en **Destino del monitor** (consulte [Opciones de configuración](#opciones-de-configuración)). Haga clic en **Probar monitor**: la prueba empieza en una sonda que comprueba el monitor. Si quiere, elija otra en **Seleccionar sonda** y luego haga clic en **Ejecutar prueba**. **Resultado de la prueba del monitor** muestra lo que recibió la sonda. También dice qué criterio cumple la respuesta y qué vendría después: el estado, el incidente o la alerta, y a quién se avisa.

### Revisar los criterios

**Criterios** empieza con los [criterios predeterminados](#criterios-predeterminados): sin conexión cuando el sitio no responde o responde con un error, en línea con cualquier estado `2xx` o `3xx`. Cámbielos si lo necesita y haga clic en **Siguiente**.

### Elegir sondas y crear

Conserve o cambie las **Sondas** y el **Intervalo de monitoreo** (empieza en **Cada 5 minutos**), y haga clic en **Crear monitor**. Se abre la página del monitor.
:::

## Opciones de configuración

### URL del sitio web

La página que se comprueba, como URL completa con su esquema: `https://example.com`, `https://example.com/pricing` o `http://example.com:8080/health`. Puede poner un [secreto de monitor](/docs/monitor/monitor-secrets) en la URL como `{{monitorSecrets.NAME}}`, por ejemplo un token en la cadena de consulta. El error de una comprobación fallida nombra la URL solo por su esquema, su host y su puerto, como `https://example.com`, así que el secreto nunca se muestra.

### Marcadores de URL dinámicos

Cuando un CDN o un proxy de caché está delante del sitio, una sonda puede recibir la respuesta de la caché en lugar de su servidor. Para saltarse la caché, añada un marcador a la URL; la sonda lo sustituye por un valor nuevo en cada comprobación.

| Marcador | Se sustituye por | Valor de ejemplo |
| --- | --- | --- |
| `{{timestamp}}` | La hora Unix actual, en segundos | `1719500000` |
| `{{random}}` | Una cadena aleatoria y única de 32 caracteres hexadecimales | `3f2b8c1d9e7a4b6c8d0e1f2a3b4c5d6e` |

Una URL con un marcador:

```text
https://example.com/health?cb={{timestamp}}
```

Lo que la sonda solicita en dos comprobaciones separadas por cinco minutos:

```text
https://example.com/health?cb=1719500000
https://example.com/health?cb=1719500300
```

Use `{{random}}` de la misma manera: `https://example.com/health?nocache={{random}}`.

### Más campos

Estos ajustes están plegados en **Más campos**, dentro de **Destino del monitor**. El encabezado plegado los enumera y muestra cuáles ha cambiado.

| Campo | Predeterminado | Qué hace |
| --- | --- | --- |
| **No seguir redirecciones** | Desactivado | Juzgar la primera respuesta en lugar de seguir las redirecciones. Consulte [más abajo](#no-seguir-redirecciones). |
| **Permitir certificados autofirmados** | Desactivado | Omitir la validación del certificado TLS para el propio nombre de host del monitor. |
| **Usar certificado de cliente (mTLS)** | Desactivado | Presentar un certificado de cliente y una clave privada. Consulte [Certificado de cliente (mTLS)](#certificado-de-cliente-mtls). |
| **Tiempo de espera de la solicitud (segundos)** | `60` | Cuánto esperar cada intento. El máximo es de 60 segundos. |
| **Reintentos en caso de fallo** | El predeterminado de la sonda, normalmente `3` | Cuántas veces reintentar un intento fallido. El máximo es 3. Consulte [Reintentos y tiempos de espera](#reintentos-y-tiempos-de-espera). |

#### No seguir redirecciones

De forma predeterminada, la sonda sigue las redirecciones (`301`, `302`, `303`, `307` y `308`), hasta 10, y juzga la página en la que termina. Active **No seguir redirecciones** para juzgar en su lugar la propia respuesta de redirección, por ejemplo para comprobar que `http://` redirige a `https://`. Los [criterios predeterminados](#criterios-predeterminados) cuentan una respuesta de redirección como en línea.

**Permitir certificados autofirmados** sigue las redirecciones que se quedan en el propio nombre de host del monitor. Una redirección a otro nombre de host se verifica como siempre.

#### Certificado de cliente (mTLS)

Si el sitio exige TLS mutuo, active **Usar certificado de cliente (mTLS)** y rellene:

| Campo | Qué introducir |
| --- | --- |
| **Certificado de cliente (PEM)** | El certificado de cliente codificado en PEM que se presenta. |
| **Clave privada de cliente (PEM)** | La clave privada correspondiente, codificada en PEM. |
| **Frase de contraseña de la clave privada de cliente** | Opcional. La frase de contraseña, solo si la clave privada está cifrada. |

Equivale a las opciones `--cert` y `--key` de curl:

```bash
curl --cert client.crt --key client.key https://example.com/health
```

Para mantener la clave fuera de los ajustes del monitor, guarde el certificado y la clave como [secretos de monitor](/docs/monitor/monitor-secrets) e introduzca `{{monitorSecrets.NAME}}` en estos campos. Los secretos se rellenan en el servidor, y sus valores nunca aparecen en el panel.

El certificado de cliente solo se presenta mientras la solicitud se mantiene en el origen de la URL del monitor (el mismo esquema, host y puerto). Tras una redirección a otro origen, la sonda continúa sin él.

#### Reintentos y tiempos de espera

**Reintentos en caso de fallo** cuenta los reintentos _después_ del primer intento, así que `0` ejecuta la comprobación una vez y `2` hasta tres veces. Si se deja en blanco, usa el valor predeterminado de la sonda: 3, a menos que `PROBE_MONITOR_RETRY_LIMIT` de la sonda indique otra cosa. La sonda espera un segundo entre intentos. Una comprobación debe caber en el 90 % del intervalo de monitoreo: cada intento recibe el **Tiempo de espera de la solicitud (segundos)** completo, o el tiempo que queda cuando es menor, y un intento fallido solo se reintenta cuando queda tiempo para otro igual de largo. Un monitor que se comprueba cada minuto, con el valor predeterminado de 60 segundos, recibe un solo intento de 54 segundos cuando nada responde.

Estos fallos se reintentan: errores de conexión, tiempos de espera agotados, respuestas `4xx` y `5xx`, y respuestas más lentas que 10 segundos. Estos no, porque reintentar no los cambia: una URL no válida o bloqueada, más de 10 redirecciones y una respuesta de más de 512 KiB. Tampoco un estado `4xx` o `5xx` que sus criterios cuentan como en línea, como el `401` de una página tras un inicio de sesión o el `404` de una dirección que debe seguir sin existir. Una respuesta más lenta que 10 segundos solo se reintenta cuando un criterio lee el tiempo de respuesta.

## Criterios de monitoreo

Los criterios deciden cuándo el sitio web cuenta como en línea, degradado o sin conexión, y si eso declara un incidente o crea una alerta. Cada criterio comprueba uno o más filtros:

| Filtro | Condiciones | Qué comprueba |
| --- | --- | --- |
| **En línea** | **Verdadero**, **Falso** | Si el sitio respondió, sea cual sea el código de estado. |
| **Código de estado de respuesta** | **Igual a**, **Distinto de**, **Mayor que**, **Menor que**, **Mayor o igual que**, **Menor o igual que** | El código de estado HTTP. |
| **Tiempo de respuesta (en ms)** | **Mayor que**, **Menor que**, **Mayor o igual que**, **Menor o igual que** | Cuánto tardó la solicitud, redirecciones incluidas. |
| **Cuerpo de la respuesta** | **Contiene**, **No contiene** | Texto en el cuerpo de la respuesta. La coincidencia distingue mayúsculas y minúsculas. |
| **Encabezado de respuesta** | **Contiene**, **No contiene** | Si la respuesta tiene un encabezado con este nombre. Escriba el nombre en minúsculas, como `x-cache`. |
| **Valor del encabezado de respuesta** | **Contiene**, **No contiene** | Si un encabezado tiene exactamente este valor, comparado en minúsculas, como `no-store`. |
| **Expresión de JavaScript** | **Se evalúa como verdadero** | Una expresión sobre la respuesta. Consulte [Expresiones JavaScript](/docs/monitor/javascript-expression). |
| **Tiempo de espera de la solicitud agotado** | **Verdadero**, **Falso** | Si la solicitud agotó el tiempo de espera en todos los intentos. |

**Añadir criterios** añade un criterio que ya lleva el nombre de su filtro, por ejemplo _Response Time (in ms) is above 3000_. El nombre cambia con los filtros hasta que escribe uno propio. La descripción es opcional: para añadirla, abra los **Ajustes** del criterio.

Con dos o más filtros, **Condición de coincidencia** decide si deben coincidir **Todos** o basta con **Cualquiera**. Las **Acciones** de un criterio deciden qué hace: cambiar el estado del monitor, crear una alerta, declarar un incidente, o varias de estas cosas.

### Criterios predeterminados

Un monitor de sitio web nuevo empieza con dos criterios, así que funciona sin cambiar nada:

- **Sin conexión** — el sitio web no responde, o responde con un código de estado de `400` o superior (o inferior a `200`). El monitor se marca como **Sin conexión** y se crea un incidente. El incidente se resuelve solo cuando el sitio web vuelve.
- **En línea** — el sitio web responde con cualquier código de estado `2xx` o `3xx`, como `200`, `204` o `301`. El monitor se marca como **Operativo**.

En la lista de criterios llevan el nombre del monitor: «Comprobar si _nombre del monitor_ está sin conexión» y «Comprobar si _nombre del monitor_ está en línea».

Así que una página que responde `204 No Content`, o una redirección que vigila con **No seguir redirecciones** activado, cuenta como disponible. Si para usted solo un código de estado significa que está sano, cambie ambos criterios en la página **Configuración → Criterios** del monitor: por ejemplo **Código de estado de respuesta** / **Igual a** / `200` en el criterio en línea y **Distinto de** / `200` en el de sin conexión, en lugar de los dos filtros de código de estado que tiene cada uno.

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
| Marcar el sitio como degradado cuando es lento | **Tiempo de respuesta (en ms)** | **Mayor que** | `3000` |
| Detectar una página de error servida con `200` | **Cuerpo de la respuesta** | **No contiene** | `Welcome` |
| Comprobar que hay un encabezado del CDN | **Encabezado de respuesta** | **Contiene** | `x-cache` |
| Aceptar solo `200` como sano | **Código de estado de respuesta** | **Igual a** | `200` |

Para superar un reinicio, active **Evaluar estos criterios durante un periodo de tiempo** en el filtro del cuerpo de la respuesta y elija **Todos los valores** durante 15 minutos.

## Solución de problemas

:::details El monitor está sin conexión, pero el sitio carga en mi navegador
La sonda recibió una respuesta distinta a la de su navegador. La causa raíz del incidente, y **Registros de monitoreo** en el monitor, muestran lo que vio la sonda. Causas habituales:

- Un cortafuegos o un filtro de bots bloquea las sondas. Permita las [direcciones IP de las sondas de OneUptime Cloud](/docs/configuration/ip-addresses). Un filtro de bots también puede dejar pasar las comprobaciones por el `User-Agent` que llevan, `OneUptime-Probe/<version>`.
- El sitio solo es accesible en su red. Use una [sonda personalizada](/docs/probe/custom-probe) dentro de ella.
- El certificado es autofirmado o de una autoridad privada. Active **Permitir certificados autofirmados**, o vigile el certificado por separado con un [monitor de certificado SSL](/docs/monitor/ssl-certificate-monitor).
:::

:::details La comprobación falla con «Remote response exceeded the allowed size.»
La sonda lee como máximo 512 KiB de una respuesta, y esta página es más grande. Apunte el monitor a una página más pequeña, como un endpoint de salud, o quite los filtros **Cuerpo de la respuesta** y **Expresión de JavaScript** para que la sonda solo necesite los encabezados.
:::

:::details La comprobación falla con «Monitor target exceeded 10 redirects.»
La URL redirige más de 10 veces, normalmente en bucle. Abra la URL con `curl -IL` para ver la cadena, y apunte el monitor a la página en la que debería terminar la cadena.
:::

:::details La comprobación falla con un mensaje sobre una dirección de red privada
La URL se resuelve en una dirección privada, y la sonda que ejecutó la comprobación no tiene permiso para llegar a direcciones privadas. En una sonda autoalojada, actívelo con `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS`: consulte [Acceso a red privada](/docs/self-hosted/private-network-access).
:::

## Próximos pasos

:::cards
- [Monitor de API](/docs/monitor/api-monitor): Llamar a un endpoint con un método, encabezados y un cuerpo.
- [Monitor de certificado SSL](/docs/monitor/ssl-certificate-monitor): Recibir un aviso antes de que caduque el certificado del sitio.
- [Secretos del monitor](/docs/monitor/monitor-secrets): Mantener tokens y claves fuera de los ajustes del monitor.
- [Incidentes](/docs/incidents/index): Qué ocurre después de que el monitor declara uno.
:::
