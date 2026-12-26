# Monitor de ping

Un monitor de ping comprueba que un host responde al ping (solicitudes de eco ICMP) y mide el tiempo de ida y vuelta, la pérdida de paquetes y el jitter. Úselo para servidores, routers, cortafuegos y otros dispositivos a los que llega por nombre de host o dirección IP.

:::cards
- [Crear el monitor](#crear-un-monitor-de-ping): Seis pasos en el panel.
- [Opciones de configuración](#opciones-de-configuración): El host, el tiempo de espera y los reintentos.
- [Criterios de monitoreo](#criterios-de-monitoreo): Accesibilidad, latencia, pérdida de paquetes y jitter.
- [Solución de problemas](#solución-de-problemas): Cuando el host funciona pero el monitor dice que está sin conexión.
:::

## Cómo funciona

En cada comprobación, una sonda envía cinco solicitudes de eco al host, separadas por un quinto de segundo. Si vuelve al menos una respuesta, el host está en línea, y la sonda registra el tiempo medio de ida y vuelta como tiempo de respuesta, junto con la pérdida de paquetes, el jitter y las respuestas más rápida y más lenta. Si no vuelve ninguna respuesta, la sonda lo intenta de nuevo, hasta el número de reintentos que permita. Después, OneUptime pasa el resultado por los criterios del monitor.

```mermaid title="Una comprobación de un host"
flowchart TB
    send["Enviar 5 solicitudes de eco"] --> reply{"¿Alguna respuesta?"}
    reply -->|"Sí"| measure["Registrar el tiempo de ida y vuelta,<br/>la pérdida de paquetes y el jitter"]
    reply -->|"No, quedan reintentos"| send
    reply -->|"No, sin reintentos"| trace["Trazar la ruta de red"]
    measure --> criteria["Comprobar los criterios"]
    trace --> criteria
```

Cuando una comprobación falla, la sonda también traza la ruta hasta el host y busca su nombre, y adjunta lo que encontró al resultado como **Ruta de red en el momento del fallo**, para que vea dónde se cortó la ruta.

> [!NOTE]
> Algunos proveedores de hosting bloquean ICMP en las máquinas donde se ejecuta una sonda. Una sonda que no puede enviar pings en absoluto se conecta en su lugar al puerto TCP `80` del host. Un host que acepta o rechaza la conexión está en línea, y uno que deja de responder ahí está sin conexión. La pérdida de paquetes y el jitter no se miden entonces.

Una sonda que ha perdido su propia conexión de red no informa de ningún resultado, así que no puede marcar su host como sin conexión.

## Antes de empezar

- **Un rol que pueda crear monitores**: Propietario del proyecto, Administrador del proyecto, Miembro del proyecto, Administrador de monitores o Miembro de monitores, o un rol personalizado con el permiso Create Monitor.
- **Una sonda que pueda llegar al host**, con ICMP permitido por el camino. Las sondas predeterminadas de su proyecto se eligen para cada monitor nuevo. Si un cortafuegos protege el host, permita las solicitudes de eco ICMP desde las [direcciones IP de las sondas de OneUptime Cloud](/docs/configuration/ip-addresses). Un host en una red privada necesita una [sonda personalizada](/docs/probe/custom-probe) dentro de esa red.

## Crear un monitor de ping

:::steps
### Empezar un monitor nuevo

Vaya a **Monitores** y haga clic en **Crear monitor**. En **Tipo de monitor**, elija **Ping**.

### Introducir el host

En **Nombre de host o dirección IP**, introduzca el nombre de host o la dirección IPv4 o IPv6 a la que hacer ping, como `example.com` o `192.168.1.1`. Introduzca solo el host, sin `http://` ni puerto.

### Ponerle nombre

El **Nombre** se rellena con lo que introdujo, por ejemplo `example.com`. Consérvelo o introduzca uno propio, como `Core router`, y haga clic en **Siguiente**.

### Probarlo

Haga clic en **Probar monitor**: la prueba empieza en una sonda que comprueba el monitor. Si quiere, elija otra en **Seleccionar sonda** y luego haga clic en **Ejecutar prueba**. **Resultado de la prueba del monitor** muestra los tiempos de ida y vuelta y la pérdida de paquetes que vio la sonda. También dice qué criterio cumple la respuesta y qué vendría después: el estado, el incidente o la alerta, y a quién se avisa.

### Revisar los criterios

**Criterios** empieza con los [criterios predeterminados](#criterios-predeterminados): sin conexión cuando el host no responde, en línea cuando responde. Cámbielos si lo necesita y haga clic en **Siguiente**.

### Elegir sondas y crear

Conserve o cambie las **Sondas** y el **Intervalo de monitoreo** (empieza en **Cada 5 minutos**), y haga clic en **Crear monitor**. Se abre la página del monitor.
:::

## Opciones de configuración

| Campo | Predeterminado | Qué introducir |
| --- | --- | --- |
| **Nombre de host o dirección IP** | Ninguno | El host al que hacer ping, como `example.com`, `192.168.1.1` o `2001:db8::1`. Un nombre de host se resuelve en cada comprobación, así que el monitor sigue los cambios de DNS. |
| **Tiempo de espera de la solicitud (segundos)** (en **Más campos**) | `5` | Cuánto esperar una respuesta en cada intento, después de su última solicitud de eco. El máximo es de 60 segundos. |
| **Reintentos en caso de fallo** (en **Más campos**) | El predeterminado de la sonda, normalmente `3` | Cuántas veces reintentar un intento fallido. El máximo es 3. |

**Reintentos en caso de fallo** cuenta los reintentos _después_ del primer intento, así que `0` ejecuta la comprobación una vez y `2` hasta tres veces. Si se deja en blanco, usa el valor predeterminado de la sonda: 3, a menos que `PROBE_MONITOR_RETRY_LIMIT` de la sonda indique otra cosa. Cada fallo se reintenta, incluidos los tiempos de espera agotados, con una pausa de un segundo entre intentos. Una comprobación correcta cuyas respuestas tardaron más de 10 segundos también se vuelve a comprobar.

Para vigilar una dirección IP fija y nunca un nombre de host, puede usar en su lugar un [monitor de IP](/docs/monitor/ip-monitor). Ejecuta la misma comprobación.

## Criterios de monitoreo

Los criterios deciden cuándo el host cuenta como en línea, degradado o sin conexión, y si eso declara un incidente o crea una alerta. Cada criterio comprueba uno o más filtros:

| Filtro | Condiciones | Qué comprueba |
| --- | --- | --- |
| **En línea** | **Verdadero**, **Falso** | Si al menos una solicitud de eco recibió respuesta. |
| **Tiempo de respuesta (en ms)** | **Mayor que**, **Menor que**, **Mayor o igual que**, **Menor o igual que** | El tiempo medio de ida y vuelta de las respuestas. |
| **Pérdida de paquetes (en %)** | **Mayor que**, **Menor que**, **Mayor o igual que**, **Menor o igual que** | La parte de las cinco solicitudes de eco que no recibió respuesta. |
| **Jitter (en ms)** | **Mayor que**, **Menor que**, **Mayor o igual que**, **Menor o igual que** | La desviación estándar de los tiempos de ida y vuelta entre los paquetes enviados en una comprobación. |
| **Tiempo de espera de la solicitud agotado** | **Verdadero**, **Falso** | Si el ping agotó el tiempo de espera en todos los intentos. Esto incluye un host que se notifica como inaccesible, pero no un ping que la sonda no pudo enviar. |

Con dos o más filtros, **Condición de coincidencia** decide si deben coincidir **Todos** o basta con **Cualquiera**. Las **Acciones** de un criterio deciden qué hace: cambiar el estado del monitor, crear una alerta, declarar un incidente, o varias de estas cosas.

### Criterios predeterminados

Un monitor de ping nuevo empieza con dos criterios:

- **Sin conexión** — el host no responde a ninguna de las solicitudes de eco, o no es accesible en absoluto, después de todos los reintentos. El monitor se marca como **Sin conexión** y se crea un incidente llamado «_nombre del monitor_ está sin conexión». El incidente se resuelve solo cuando el host vuelve a responder.
- **En línea** — el host responde. El monitor se marca como **Operativo**.

Los criterios se comprueban de arriba abajo, y el primero que coincide decide qué ocurre. Cuando ninguno coincide, el monitor muestra su estado predeterminado: **Operativo**, salvo que elija otro en **Más campos**, debajo de los criterios.

Un host que no responde a ninguna de las solicitudes de eco tiene una pérdida de paquetes del 100 %, así que un criterio sobre **Pérdida de paquetes (en %)** también coincide. Póngalo debajo del criterio sobre **En línea**, para que el host se marque como sin conexión y no solo como degradado. Si está encima, OneUptime comprueba igualmente primero el criterio sobre **En línea** cuando no vuelve ninguna respuesta.

### Evaluar durante un periodo de tiempo

**Evaluar estos criterios durante un periodo de tiempo** es una casilla debajo de un filtro, disponible para **En línea**, **Tiempo de respuesta (en ms)**, **Pérdida de paquetes (en %)**, **Jitter (en ms)** y **Tiempo de espera de la solicitud agotado**. Actívela para juzgar una ventana de comprobaciones anteriores en lugar de la última: elija una agregación en **Evaluar** y una ventana, de 2 minutos a 24 horas, en **En el último período de**.

| Agregación | Coincide cuando |
| --- | --- |
| **Promedio**, **Suma**, **Valor máximo**, **Valor mínimo**, **Percentil** | Esa cifra, en la ventana, cumple la condición, como el tiempo de respuesta p95. Solo filtros numéricos. |
| **Todos los valores** | Cada comprobación de la ventana cumple la condición. |
| **Cualquier valor** | Al menos una comprobación de la ventana cumple la condición. |
| **Recuento**, **Porcentaje**, **Cambios de estado** | Cuántas comprobaciones cumplieron la condición, su proporción o cuántas veces pasaron de cumplirla a no cumplirla se compara con el número definido debajo. |
| **Comprobación anterior** | Esta comprobación, comparada con la comprobación anterior de la sonda según **Cambio respecto a la comprobación anterior**: un tiempo de respuesta más de un 50 % por encima, por ejemplo. Un filtro verdadero o falso coincide en la comprobación que empezó a cumplir la condición. |

La opción **Todos los valores** solo coincide cuando la ventana está realmente cubierta por datos. Un monitor recién creado, o uno cuyas comprobaciones dejaron de registrarse, no tiene historial suficiente para decir nada de los últimos N minutos, así que el criterio espera en lugar de coincidir con la única lectura que tiene. **Cualquier valor** es el ajuste para «avísame en cuanto una sola comprobación supere el umbral» y sigue disparándose de inmediato.

**Tiempo de espera de la solicitud agotado** no es un número que OneUptime registre, así que registra si el filtro coincidió en cada comprobación, y juzga la ventana a partir de ese registro con **Todos los valores** o **Cualquier valor**. También puede contarlo con **Recuento**, **Porcentaje** o **Cambios de estado**. Con **Comprobación anterior**, el filtro coincide en la comprobación en la que empezó a coincidir.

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
| Sin conexión cuando el host no es accesible | **En línea** | **Falso** | — |
| Alertar cuando la latencia es alta | **Tiempo de respuesta (en ms)** | **Mayor que** | `200` |
| Marcar el host como degradado en un enlace con pérdidas | **Pérdida de paquetes (en %)** | **Mayor que** | `20` |
| Alertar ante una conexión inestable | **Jitter (en ms)** | **Mayor que** | `30` |

Para alertar solo cuando la latencia se mantiene alta, active **Evaluar estos criterios durante un periodo de tiempo** para el filtro de tiempo de respuesta y elija **Todos los valores** durante **5** minutos.

## Solución de problemas

:::details El host funciona, pero el monitor dice que está sin conexión
El host, o un cortafuegos delante de él, no responde a las solicitudes de eco ICMP de la sonda. Muchos servidores y redes en la nube descartan el ping de forma predeterminada. Permita las solicitudes de eco ICMP desde las sondas, o vigile en su lugar un servicio del host con un [monitor de puerto](/docs/monitor/port-monitor). **Ruta de red en el momento del fallo**, en la comprobación fallida, muestra hasta dónde llegó la ruta.

Si el resultado de la comprobación muestra **Comprobado con**, la sonda no pudo enviar pings y se conectó en su lugar al puerto TCP `80`. Un host que antes respondía ahí y ahora calla aparece como sin conexión. Ejecute el monitor en una sonda que pueda enviar pings.
:::

:::details Ninguna sonda puede comprobar este monitor
Ninguna de sus sondas puede enviar pings, y el host tampoco responde en el puerto TCP `80`, así que nada dice si está en línea. El estado del monitor sigue siendo el último registrado, y a los 15 minutos se avisa a sus propietarios. La página de la sonda dice, en **Autocomprobaciones**, por qué no puede enviar pings. Ejecute el monitor en una sonda que pueda, o devuélvale a esta sus pings: vea [qué necesita una sonda para enviar pings](/docs/probe/custom-probe#qué-necesita-una-sonda-para-hacer-ping).
:::

:::details La comprobación falla con «This probe could not resolve» para el host
El servidor DNS de la sonda no conoce el nombre de host. Revise el nombre, o introduzca en su lugar la dirección IP. Un nombre que solo se resuelve dentro de su red necesita allí una [sonda personalizada](/docs/probe/custom-probe).
:::

:::details La pérdida de paquetes y el jitter están vacíos
Si solo está vacío el jitter, el host no respondió a ninguna de las solicitudes de eco: la pérdida de paquetes es del 100 %, y sin respuestas no hay jitter.

Si ambos están vacíos, la sonda no envió ningún ping. Una sonda que no puede enviar pings comprueba en su lugar el puerto TCP `80`, que no mide ninguno de los dos. Ejecute el monitor en una sonda que tenga permiso para enviar ICMP.

El resultado de la comprobación lo indica en **Comprobado con**, con el motivo de la sonda. Para devolver los pings a una [sonda personalizada](/docs/probe/custom-probe#qué-necesita-una-sonda-para-hacer-ping), conceda a su contenedor `CAP_NET_RAW` o defina `net.ipv4.ping_group_range` y, después, reiníciela; donde su red bloquee ICMP, permita el ICMP saliente desde ella. La página de la sonda muestra en **Autocomprobaciones** si puede enviar pings. Una sonda global la ejecuta quien administra su servidor de OneUptime, no su proyecto, así que su resultado no da ningún motivo: elija otra sonda en **Configuración → Sondas e intervalo**, como una sonda personalizada que pueda enviar pings.
:::

## Próximos pasos

:::cards
- [Monitor de IP](/docs/monitor/ip-monitor): Vigilar una dirección IPv4 o IPv6 fija.
- [Monitor de puerto](/docs/monitor/port-monitor): Comprobar un servicio del host, no solo el host.
- [Sondas personalizadas](/docs/probe/custom-probe): Hacer ping a hosts de su propia red.
- [Incidentes](/docs/incidents/index): Qué ocurre después de que el monitor declara uno.
:::
