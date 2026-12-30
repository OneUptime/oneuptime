# Monitor de dispositivos de red

Monitorea switches, routers, firewalls, puntos de acceso, PDU, cámaras e impresoras: todo lo que tenga una dirección en tu red, hable SNMP o no.

Añade un dispositivo con su dirección y una sonda, y la sonda le hace ping según un horario: el dispositivo obtiene un estado activo o caído, un lugar en el mapa de la red y un voto en la salud de su sitio. Dale credenciales SNMP y la misma sonda también lo recorre por SNMP (walk): las interfaces y los ópticos que contienen, el inventario de hardware, los vecinos LLDP y CDP, y los OID de salud. Añade un monitor, o una política de alertas para toda una flota, y sus sondeos y traps generan incidentes y alertas.

:::cards
- [Añadir un dispositivo](#añadir-un-dispositivo-de-red): Su dirección y una sonda, en una sola página.
- [Descubrir una red](#descubrir-dispositivos-con-un-escaneo-de-red): Recorre un rango de direcciones e importa lo que responda.
- [Leer dispositivos por SNMP](#credenciales-snmp-y-perfiles-de-credenciales): Interfaces, ópticos, inventario y salud.
- [Recibir alertas](#alertas): Un monitor para un dispositivo, una política para una flota.
- [Ver el mapa](#topología-de-la-red): Vecinos dibujados en vivo, exportados como PDF.
- [Resolver un problema](#solución-de-problemas): Dispositivos pendientes, recorridos fallidos, traps que no llegan.
:::

## Cómo funciona

```mermaid title="Cómo se vigila un dispositivo de red"
flowchart TB
    Probe["Sonda en la red<br/>del dispositivo"]
    Device["Dispositivo de red"]
    Data["Estado, métricas,<br/>interfaces, mapa"]
    Monitor["Monitor de<br/>dispositivo de red"]
    Policy["Política de alertas"]
    Incident["Incidente o alerta"]
    Probe -->|"Ping, en<br/>cada sondeo"| Device
    Probe -->|"Recorrido SNMP,<br/>con credenciales"| Device
    Device -->|"Traps<br/>SNMP"| Probe
    Device --> Data
    Data --> Monitor
    Policy --->|"Aprovisiona"| Monitor
    Monitor -->|"Criterio cumplido"| Incident
```

El dispositivo y el monitor hacen trabajos distintos:

| Parte | Qué hace | Cuándo la necesitas |
| --- | --- | --- |
| El dispositivo | Su sonda lo sondea según el horario propio del dispositivo. Cada sondeo registra la accesibilidad, el tiempo de ida y vuelta del ping y la pérdida de paquetes; un sondeo con credenciales SNMP también lee la identidad, las interfaces, los vecinos y los OID de salud del dispositivo. | Siempre: el dispositivo es lo que añades. |
| Un monitor | Evalúa criterios sobre cada resultado de sondeo y cada trap del dispositivo, y abre incidentes y alertas. | Solo para incidentes y alertas. El estado, el inventario, los gráficos y el mapa no necesitan un monitor. |

## Antes de empezar

- **Una sonda que pueda alcanzar el dispositivo.** La sonda hace ping al dispositivo y lo recorre desde su propia red, así que un dispositivo en una dirección privada necesita una [sonda personalizada](/docs/probe/custom-probe) dentro de esa red: una sonda en internet pública no puede alcanzarlo.
- **SNMP, para algo más que ping.** Opcional. Una cadena de comunidad v1 o v2c, o un usuario SNMPv3, configurado en el dispositivo, con UDP 161 abierto desde la sonda. Sin eso, el dispositivo solo recibe ping.
- **Traps, syslog y flujos.** Opcional. La sonda recibe traps SNMP en UDP 162, syslog en UDP y TCP 5140, y registros de flujo en UDP 2055, 4739 y 6343; abre esos puertos desde tus dispositivos hacia la sonda.

## La vista general de la red

**Red → Vista general** es donde se abre el área de Red, y empieza por la respuesta: una frase que dice si tu red está sana y, si no lo está, qué falla, la peor noticia primero.

| Lo que dice | Cuándo |
| --- | --- |
| **3 dispositivos están caídos** | La sonda o el monitor de un dispositivo no puede alcanzarlo. |
| **2 sitios requieren atención** | Todos los dispositivos responden, pero la salud de un sitio no es operativa. |
| **5 interfaces están caídas** | Todos los dispositivos responden, pero hay puertos apagados. |
| **2 dispositivos no informan de sus detalles** | Responden al ping, pero su recorrido SNMP falla, así que sus interfaces y su salud no se actualizan: normalmente son las credenciales. |
| **Esperando la primera comprobación** | Se añadieron dispositivos y su sonda aún no los ha comprobado. |
| **Los 40 dispositivos están activos** | Todos los dispositivos responden. Los dispositivos que aún esperan su primera comprobación se cuentan en una línea aparte. |

Debajo, una línea dice si algo genera un incidente cuando un dispositivo cae: cuántas [políticas de alertas](#políticas-de-alertas) están activas, o un enlace **Configurar alertas** cuando no hay ninguna. Los botones **Añadir dispositivo** y **Descubrir dispositivos** a su lado abren esos formularios, y los mosaicos y las listas de abajo dan el detalle: los dispositivos y sitios que requieren atención, la flota por fabricante y los escaneos recientes.

Mientras no se ha añadido nada, la vista general te guía en su lugar por tres pasos. **Pon una sonda en tu red**: una sonda hace ping a tus dispositivos y los recorre desde dentro de su red, así que **Añadir una sonda** le pone nombre a una, muestra el comando que la ejecuta y espera a que se conecte. **Incorpora tus dispositivos**: **Descubrir dispositivos** escanea un rango de direcciones para que elijas qué añadir, lo mejor para toda una red o un sitio nuevo, y **Añadir un solo dispositivo** añade uno por su dirección IP o su nombre de host. **Recibe un aviso cuando un dispositivo se caiga**: **Configurar alertas** abre las [políticas de alertas](#políticas-de-alertas), donde la política recomendada está a un clic. En OneUptime Cloud, [añadir una sonda](/docs/probe/custom-probe) necesita el plan Growth: por debajo de él, el paso lo indica y enlaza en su lugar a tu configuración de facturación, y las sondas propias de OneUptime en internet pueden seguir comprobando los dispositivos con una dirección pública.

El menú Red mantiene a la vista lo que abres cada día: **Vista general**, **Dispositivos**, **Sitios**, **Mapa**, **Tráfico**, **Eventos** y **Descubrimiento**. El resto queda plegado en secciones, y una sección se abre sola en cualquiera de sus páginas:

| Sección | Páginas |
| --- | --- |
| **Topología** | **Topología del dispositivo**, **Dispositivos descubiertos**, **Matriz de latencia**, **Enlaces del sitio**, **Enlaces del dispositivo** |
| **Reglas** | **Reglas de importación automática**, **Reglas de asignación de sitios**, **Reglas de nomenclatura**, **Reglas del propietario**, **Reglas de etiquetas**, **Reglas de enlaces**, **Registros de auditoría** |
| **Ajustes** | **Políticas de alertas**, **Credenciales SNMP**, **Roles de dispositivo**, **Tipos de sitio**, **Nombres de dirección**, **Plantillas de recopilación de OID** |
| **Avanzado** | **Recorrido SNMP**, **Dispositivos archivados** |

## Añadir un dispositivo de red

:::steps
### Abrir la lista de dispositivos
Ve a **Red → Dispositivos** y haz clic en **Añadir dispositivo**. **Añadir dispositivo** en la **Vista general** de Red abre el mismo formulario.

### Escribir la dirección del dispositivo
En **Nombre de host**, escribe su dirección IP o su nombre de host. Deja **Nombre** vacío para que el dispositivo se llame como su nombre de host.

### Comprobar el sitio y la sonda
Elige el **Sitio** donde está el dispositivo, si usas sitios. **Sonda** se rellena con la sonda predeterminada del sitio, o con la única sonda personalizada del proyecto; asegúrate de que sea una que pueda alcanzar el dispositivo.

### Añadir el dispositivo
Haz clic en **Añadir dispositivo**. En un par de minutos, la sonda hace ping al dispositivo y su estado pasa a **Activo** o **Caído**. Con credenciales SNMP, su vista general también se rellena con la identidad, las interfaces y la salud del dispositivo tras el primer recorrido correcto.
:::

El formulario es una sola página — el nombre de host, un nombre, el sitio y la sonda —, con **SNMP** y **Más campos** plegados debajo. No pregunta nada sobre cómo se monitorea el dispositivo: cada dispositivo que añades lo sondea su sonda, y la [anulación con monitor vinculado](#la-anulación-con-monitor-vinculado) está en la página **Ajustes** del dispositivo para los pocos dispositivos que la necesitan.

Los detalles de un dispositivo — su nombre, descripción, rol, sitio, etiquetas y direcciones — se editan después en un solo lugar: la tarjeta **Ajustes del dispositivo** de su página **Ajustes**. La tarjeta **Detalles del dispositivo** de su vista general los muestra, con un enlace **Editar en Ajustes**.

### El dispositivo

| Campo | Descripción | Obligatorio |
| --- | --- | --- |
| Nombre de host | La dirección IP o el nombre de host al que la sonda hace ping, y que recorre por SNMP cuando el dispositivo tiene credenciales. | Sí |
| Nombre | Un nombre descriptivo, como core-switch-01. Déjalo vacío y el dispositivo se llamará como su nombre de host. La API hace lo mismo: un dispositivo creado sin nombre se llama como su nombre de host. | No |
| Sitio | El [sitio de red](/docs/monitor/network-sites) donde está el dispositivo. La salud del sitio se resume a partir de sus dispositivos y monitores, y un sitio con una sonda predeterminada rellena la sonda de abajo. | No |
| Sonda | La sonda que hace ping a este dispositivo, lo recorre por SNMP cuando tiene credenciales, y recibe sus traps, su syslog y sus [registros de flujo](/docs/monitor/network-traffic). Debe alcanzar el dispositivo directamente: una sonda en internet pública no puede alcanzar una dirección privada. | Sí |

**Sonda** se rellena sola cuando puede: un proyecto con exactamente una sonda personalizada empieza con esa, y elegir un sitio la sustituye por la [sonda predeterminada del sitio](/docs/monitor/network-sites#valores-predeterminados-de-monitoreo). Nunca sobrescribe una sonda que hayas elegido tú. Define una sonda predeterminada en tus sitios y podrás añadir un dispositivo solo con su dirección. Un proyecto sin sonda propia lo ve indicado bajo el campo: **Añadir una sonda** a su lado abre el diálogo de la vista general en una pestaña nueva, para que el formulario se quede como lo dejaste, y las sondas del proyecto aparecen primero en la lista, bajo **Tus sondas**.

### Más campos (plegado)

| Campo | Descripción | Obligatorio |
| --- | --- | --- |
| Descripción | Texto libre. | No |
| Rol del dispositivo | Switch de núcleo, switch de acceso, firewall, etc. Fija el nivel del dispositivo en el mapa, la forma y el icono con que el mapa lo dibuja, y acota las políticas de alertas. | No |
| Dirección MAC | La MAC propia del dispositivo. El mapa la usa para colocar un dispositivo que no habla LLDP ni CDP en el puerto del switch que lo aprendió; consulta [Dispositivos solo con ping y su puerto de switch](#dispositivos-solo-con-ping-y-su-puerto-de-switch). Normalmente se aprende por ti de la tabla ARP de un router. | No |
| Crear también un monitor Ping para incidentes | La sonda ya hace ping al dispositivo y le da un estado; un monitor Ping es lo que convierte los pings fallidos en un incidente. Márcalo y se crea uno sobre el nombre de host, vinculado al dispositivo, al guardar. Cuenta para tu plan, y sus incidentes quedan desactivados hasta que los actives desde la página del monitor. | No |

Marcar el monitor Ping muestra **Ping desde las sondas**, las sondas propias del monitor. Tienen que alcanzar la red del dispositivo; deja el campo vacío para usar las sondas predeterminadas del proyecto. Para alertar sobre muchos dispositivos a la vez, usa mejor las [políticas de alertas](#políticas-de-alertas).

### SNMP (plegado, opcional)

Déjalo plegado y el dispositivo solo recibe ping: la sección plegada lo dice en una frase. El dispositivo obtiene igualmente un estado desde su primer sondeo y sigue en su sitio y en el mapa, pero no tiene interfaces, inventario ni OID de salud hasta que tenga credenciales. Abre la sección para escribir una cadena de comunidad o un usuario v3, o para elegir un perfil de credenciales guardado.

:::tabs
@tab SNMP v1 / v2c
| Campo | Descripción | Obligatorio |
| --- | --- | --- |
| Versión de SNMP | V1, V2c o V3. | Sí, empieza en V2c |
| Cadena de comunidad SNMP | La cadena de comunidad v1 o v2c, como `public`. | No: vacía significa solo ping |
| Puerto SNMP | El puerto UDP en el que escucha el agente. Si se deja en 161, vale el puerto del perfil de credenciales que use el dispositivo. | No, 161 por defecto |
| Perfil de credenciales SNMP | Un conjunto de credenciales guardado, en lugar de escribirlas aquí. | No |
@tab SNMPv3
| Campo | Descripción | Obligatorio |
| --- | --- | --- |
| Nivel de seguridad SNMP v3 | No Auth, No Priv; Auth, No Priv; o Auth, Priv. | Sí |
| Usuario SNMP v3 | El nombre de seguridad (usuario) configurado en el dispositivo. | Sí: vacío significa solo ping |
| Protocolo de autenticación SNMP v3 | MD5, SHA, SHA-256 o SHA-512. | Con autenticación |
| Clave de autenticación SNMP v3 | La frase de contraseña de autenticación. | Con autenticación |
| Protocolo de privacidad SNMP v3 | DES, AES o AES-256. | Con privacidad |
| Clave de privacidad SNMP v3 | La frase de contraseña de privacidad (cifrado). | Con privacidad |
| Contexto SNMP v3 | Solo para un agente que responde por varios dispositivos en una misma dirección, cada uno en su propio contexto: el `VF:128` de un switch lógico de Brocade. | No |
:::

Las credenciales escritas en el dispositivo prevalecen sobre un perfil de credenciales elegido a su lado, y el sitio del dispositivo también puede llevar un perfil predeterminado. Las credenciales de un perfil se cifran en reposo. Las credenciales escritas en un dispositivo también se cifran en reposo, y están protegidas por los mismos permisos de lectura.

## Cambiar muchos dispositivos a la vez

Un escaneo de descubrimiento de la red de un cliente trae docenas de dispositivos que pertenecen a un mismo sitio, comparten un rol y son de un mismo fabricante. No los abres uno a uno: selecciónalos en la lista **Dispositivos**, marcando filas o seleccionando todos los que coinciden con los filtros, y abre **Acciones masivas**.

| Acción | Qué hace |
| --- | --- |
| **Definir sitio** / **Quitar del sitio** | Mueve cada dispositivo seleccionado al sitio que elijas, donde cuenta para la salud del sitio; un dispositivo sin sonda propia toma la sonda predeterminada del sitio. **Quitar del sitio** los saca de sus sitios. Un dispositivo que coincide con una regla de asignación de sitios vuelve al sitio de la regla en su siguiente sondeo, así que para los dispositivos que el descubrimiento sigue encontrando, añade mejor una regla en **Red → Reglas → Reglas de asignación de sitios**; el diálogo **Definir sitio** enlaza a ella. |
| **Definir rol del dispositivo** / **Quitar rol del dispositivo** | Da un mismo rol a cada dispositivo seleccionado, como los veinte switches que son todos «Access Switch». Los roles son los del proyecto, en **Red → Ajustes → Roles de dispositivo**, a los que enlaza el diálogo. **Quitar rol del dispositivo** vuelve a deducir el rol de cada dispositivo a partir de su identidad SNMP. |
| **Crear monitores** | Da a cada dispositivo seleccionado un monitor de la plantilla que elijas, como hace una importación: el monitor de una plantilla de dispositivo de red lee los sondeos del dispositivo, y el de una plantilla Ping, IP, Puerto o NTP comprueba la dirección propia del dispositivo. Un dispositivo que ya tiene un monitor de esa plantilla, o uno del mismo tipo que comprueba lo mismo, lo conserva y no recibe un segundo. |
| **Aplicar plantilla del fabricante** | Añade los OID de salud y las tablas SNMP de una [plantilla del fabricante](#plantillas-de-salud-de-fabricantes) a cada dispositivo seleccionado. **Según el fabricante de cada dispositivo**, la primera opción del diálogo, elige la plantilla de cada dispositivo según lo que informa su recorrido SNMP, de modo que una selección mezclada recibe la correcta en todas partes; o elige una sola plantilla para todos. |

Cada acción es un diálogo y un guardado para toda la selección, y cada dispositivo pasa por las mismas comprobaciones que una edición en su propia página de Ajustes: los permisos, el alcance de etiquetas y de propietario de tu rol, y los límites de lo que un dispositivo puede recopilar.

**Aplicar plantilla del fabricante** muestra lo que va a hacer antes de hacer nada: cuántos dispositivos reciben qué plantilla y cuántos deja sin cambios, y por qué. Añade a lo que cada dispositivo ya recopila y no quita nada, y un dispositivo que ya tiene todo lo de la plantilla no se vuelve a escribir. Deja sin cambios un dispositivo respaldado por un monitor (nada lo sondea), un dispositivo vinculado a una [plantilla de recopilación de OID](#plantillas-de-recopilación-de-oid) (la plantilla decide lo que recopila, así que añade allí los OID del fabricante) y, al hacer coincidir, un dispositivo aún no recorrido por SNMP o cuyo fabricante no tiene plantilla.

**Crear monitores** se ejecuta en el servidor, hasta 5.000 dispositivos a la vez, y cerrar su diálogo no lo detiene. El diálogo cuenta los monitores a medida que cada uno se crea, se encuentra ya creado o falla, y **Detener** detiene la ejecución tras el dispositivo que está recibiendo su monitor. **Reintentar** vuelve a intentar solo los dispositivos que fallaron, y volver a ejecutarlo sobre los mismos dispositivos no crea nada dos veces. Un dispositivo que toma su estado de un monitor vinculado a él no recibe un monitor de dispositivo de red, porque nada lo sondea. Cada monitor cuenta para tu plan: un plan sin espacio libre se niega a empezar, y cuando se llena a mitad de camino, los dispositivos que quedan se listan como sin monitor, con el motivo, para volver a intentarlo cuando haya espacio.

Cuando una acción termina, indica cuántos dispositivos cambiaron, cuáles fallaron y por qué — un dispositivo que tu rol no puede editar, una lista por encima de su límite — y cuáles no cambió y por qué: un dispositivo que ya estaba en ese sitio o rol, o uno que la plantilla del fabricante deja sin cambios.

Las demás acciones masivas se describen donde corresponden: **Definir plantilla de recopilación de OID** en [Plantillas de recopilación de OID](#plantillas-de-recopilación-de-oid), **Recorrido SNMP** en [Recorrer muchos dispositivos a la vez](#recorrer-muchos-dispositivos-a-la-vez), **Set SNMP Credential Profile**, **Switch to Probe Polling** y **Crear monitores de ping** en [En bloque](#en-bloque), y **Shorten Names to Hostname** en [Cómo se nombran los dispositivos descubiertos](#cómo-se-nombran-los-dispositivos-descubiertos).

## Lo que hace realmente un sondeo

Cada sondeo de un dispositivo sondeado por una sonda es un ping. Cuando el dispositivo tiene credenciales SNMP utilizables, la sonda también ejecuta un recorrido SNMP completo. Los dos se ejecutan a la vez y el recorrido nunca espera al ping, así que el equipo SNMP detrás de una ACL que descarta ICMP sigue informando **Activo**.

La sonda hace ping a los dispositivos IPv4 cuyos sondeos empiezan a la vez desde un solo proceso de `fping`, con los dos ecos separados por un segundo que `ping` enviaría a cada uno. A un dispositivo que no responde a ninguno se le vuelve a hacer ping con el `ping` del sistema operativo, que indica el motivo. A los dispositivos indicados con un nombre de host o una dirección IPv6, y a todos los dispositivos de una sonda sin `fping`, se les hace ping con `ping`, lo que cuesta más CPU a la sonda.

Una sonda que no puede enviar pings se conecta en su lugar al puerto TCP `80` del dispositivo. Un dispositivo que acepta o rechaza la conexión está **Activo**, y uno que respondió allí antes y ahora calla está **Caído**. El silencio de un dispositivo que nunca respondió allí no dice nada, porque nadie le hizo ping: con credenciales SNMP decide solo el recorrido, y sin ellas el dispositivo conserva el estado que tenía, sus monitores no se evalúan y a los 15 minutos se avisa a sus propietarios. Sin pings no se miden el tiempo de ida y vuelta ni la pérdida de paquetes. Consulta [Qué necesita una sonda para hacer ping](/docs/probe/custom-probe#qué-necesita-una-sonda-para-hacer-ping).

| Resultado | Dispositivo solo con ping | Dispositivo con credenciales SNMP |
| --- | --- | --- |
| Estado (Activo o Caído) | Del ping | Del ping o del recorrido: basta con que responda uno |
| Tiempo de ida y vuelta del ping y pérdida de paquetes | Registrados como métricas del dispositivo | Registrados como métricas del dispositivo |
| Tiempo de respuesta SNMP | — | La duración del recorrido, nunca la del ping |
| Interfaces, vecinos, endpoints | — | De un recorrido correcto |
| Identidad del sistema, fabricante, modelo, número de serie | — | De un recorrido correcto |
| OID de salud y tablas SNMP | — | De un recorrido correcto |

Las credenciales utilizables son un conjunto v1 o v2c con una cadena de comunidad, o un conjunto v3 con un nombre de usuario, encontrados mediante la [cadena de credenciales](#credenciales-snmp-y-perfiles-de-credenciales). Un conjunto vacío se omite, así que un dispositivo nunca se recorre con una comunidad predeterminada adivinada.

La pérdida de paquetes reutiliza la serie del [monitor Ping](/docs/monitor/ping-monitor), así que se lee igual en todo el producto. El tiempo de ida y vuelta tiene una serie propia, `oneuptime.monitor.ping.round.trip.time`, porque en un dispositivo de red el tiempo de respuesta a secas es el del recorrido SNMP. La página **Métricas** del dispositivo grafica el uso de las interfaces y los OID de salud; el tiempo de ida y vuelta de la última hora se dibuja en el panel del dispositivo en el mapa.

### Dispositivos por sitio en los gráficos

Cada métrica de un dispositivo, también las de sus puertos, sus OID y sus tablas SNMP, lleva estos atributos:

| Atributo | Qué nombra |
| --- | --- |
| `networkDeviceId`, `deviceName` | El dispositivo |
| `probeId` | La sonda que lo sondeó |
| `siteId`, `siteName` | El [sitio](/docs/monitor/network-sites) donde está el dispositivo |
| `siteCode` | El código de ese sitio, cuando tiene uno |

Así un solo gráfico puede comparar tus sitios, y un sitio que añadas después se suma por sí solo. Elige `siteName` en **Agrupar por** en el [Explorador de métricas](/docs/telemetry/metrics-explorer) o en el gráfico de un panel, o escríbelo en [PromQL](/docs/telemetry/promql):

```text title="PromQL"
# Average round-trip time of each site's devices
avg by (siteName) (oneuptime_monitor_ping_round_trip_time)
```

Un dispositivo que mueves cuenta en su nuevo sitio desde su siguiente sondeo, y un sitio que renombras sigue como una línea nueva con su nuevo nombre. `siteId` no cambia, así que filtra por él donde un nombre pueda cambiar. Un dispositivo sin sitio no tiene ninguno de los tres.

### «SNMP fallando» no es «Caído»

Un dispositivo que responde al ping pero cuyo recorrido falla está **Activo**, marcado con **SNMP fallando**, y las dos mitades importan:

- Está activo porque algo responde en esa dirección. Pintarlo de rojo metería un dispositivo que funciona bien en tu recuento de incidentes.
- SNMP falla porque sus interfaces, su inventario y sus OID de salud han dejado de actualizarse, casi siempre por las credenciales, un agente SNMP desactivado o una ACL. Nada más en la página te diría que los números están congelados.

Un dispositivo cuyo ping y cuyo recorrido fallan los dos está simplemente **Caído**, así que la marca solo aparece junto a un estado verde.

Los monitores distinguen los dos casos de la misma manera. **Dispositivo accesible (ICMP)** juzga el ping del sondeo por sí solo, y un monitor de dispositivo de red nuevo genera una alerta, no un incidente, y sigue en línea cuando SNMP falla en un dispositivo que responde al ping: consulta [Los criterios de un monitor nuevo](#los-criterios-de-un-monitor-nuevo).

### Leer el estado de un dispositivo

Cada lugar que muestra un dispositivo — la lista de dispositivos, la página Dispositivos de un sitio, la vista general, el mapa — usa los mismos tres veredictos y los mismos calificativos a su lado.

| Veredicto | Significa |
| --- | --- |
| **Activo** | El último sondeo (ping o SNMP), o el monitor vinculado, alcanzó el dispositivo. |
| **Caído** | El último sondeo (ping o SNMP), o el monitor vinculado, no pudo alcanzar el dispositivo. |
| **Pendiente** | Sin veredicto: nunca sondeado, sondeo desactivado, sin sonda asignada, sin monitor vinculado, o el monitor vinculado está desactivado o archivado. |

| Calificativo | Aparece cuando | Qué hacer |
| --- | --- | --- |
| **Obsoleto** | No se ha intentado ningún sondeo desde hace bastante más que el intervalo del dispositivo. | Comprueba que la sonda del dispositivo está en línea y da abasto con su flota. Mientras su sonda va con retraso, los monitores del dispositivo conservan su estado hasta que llega su sondeo. |
| **Sondeo desactivado** | El sondeo del dispositivo está desactivado, así que nada lo comprueba: no tiene estado, y su sitio lo deja fuera. | Vuelve a activar **Sondeo habilitado**; el dispositivo vuelve a tener estado después de su próximo sondeo. |
| **Sin sonda** | El dispositivo se sondea por sonda pero no tiene ninguna. | Asigna una sonda que pueda alcanzarlo; nada lo sondea hasta entonces. |
| **Sin monitor** | El dispositivo usa la [anulación con monitor vinculado](#la-anulación-con-monitor-vinculado) y no hay nada vinculado. | Vincula un monitor, o vuelve a ponerlo en sondeo por sonda. |
| **SNMP fallando** | Activo por ping, pero el último recorrido SNMP falló. | Comprueba las credenciales, el agente SNMP o una ACL. |
| **Monitoreo desactivado** | El monitoreo del monitor vinculado está desactivado, así que el dispositivo muestra **Pendiente** en lugar del estado en que quedó el monitor. | Vuelve a activar el monitoreo del monitor, o vincula otro monitor. |
| **Monitor archivado** | El monitor vinculado está archivado, así que el dispositivo muestra **Pendiente** en lugar del estado en que quedó el monitor. | Desarchiva el monitor, o vincula otro monitor. |

La lista **Dispositivos** tiene un filtro **SNMP** con tres valores: **OK** (el último recorrido fue correcto), **Fallando** (el último recorrido falló) y **No configurado** (solo ping, sin credenciales o nunca sondeado). «Qué dispositivos tienen credenciales que dejaron de funcionar» está a un clic. La columna **Interfaces (activas / caídas)** de la lista muestra **Sin SNMP** en lugar de `0 / 0` para un dispositivo que recibe ping y nunca se recorre: cero puertos funcionando sería otra afirmación, y una falsa. Muestra **No leído** cuando **Recorrer interfaces** está desactivado, y un guion cuando nadie sondea el dispositivo.

## Credenciales SNMP y perfiles de credenciales

Un dispositivo se recorre con el primer conjunto de credenciales utilizable que se encuentre en este orden, y la búsqueda se detiene en el primero:

```mermaid title="Qué credenciales usa un recorrido"
flowchart TB
    Own{"¿Credenciales<br/>escritas en el<br/>dispositivo?"}
    Profile{"¿Un perfil de<br/>credenciales en<br/>el dispositivo?"}
    Site{"¿Un perfil<br/>predeterminado<br/>en su sitio?"}
    WalkOwn["Recorrer con las<br/>del dispositivo"]
    WalkProfile["Recorrer con<br/>ese perfil"]
    WalkSite["Recorrer con el<br/>perfil del sitio"]
    PingOnly["Solo ping"]
    Own --->|"Sí"| WalkOwn
    Own -->|"No"| Profile
    Profile --->|"Sí"| WalkProfile
    Profile -->|"No"| Site
    Site --->|"Sí"| WalkSite
    Site -->|"No"| PingOnly
```

El paso del sitio lee el sitio propio del dispositivo y nada más: un dispositivo en una unidad no toma un perfil definido en la región de encima. La sonda predeterminada de un sitio sí baja por el árbol, porque una sonda se copia una vez en el dispositivo mientras que las credenciales se vuelven a leer en cada sondeo; [Sitios de red](/docs/monitor/network-sites#valores-predeterminados-de-monitoreo) tiene los detalles.

El **Puerto SNMP** es del dispositivo, no de sus credenciales, así que vale con cualquiera de ellas. Un dispositivo cuyo puerto se deja en 161 se recorre en el puerto del perfil del que vienen sus credenciales, y en 161 si no hay perfil. Su página **Ajustes** indica qué puerto es.

### La página Credenciales SNMP

**Red → Ajustes → Credenciales SNMP** guarda los perfiles de credenciales del proyecto. Un perfil es un conjunto con nombre — una cadena de comunidad v1 o v2c, o un usuario v3 con su nivel de seguridad, sus protocolos y sus claves — al que apuntan tantos dispositivos y sitios como quieras. No se copia nada en los dispositivos, así que rotar una cadena de comunidad es una sola edición aquí, y cada dispositivo que usa el perfil toma el nuevo valor en su siguiente sondeo.

Los secretos de un perfil se cifran en reposo, y solo los roles que pueden leer las credenciales propias de un dispositivo pueden leerlos. Un dispositivo o sitio que muestra su perfil muestra su nombre y su versión, nunca sus secretos.

Un perfil al que todavía apunta un dispositivo o sitio no se puede eliminar: la eliminación se rechaza con un recuento de lo que la impide. Mueve esos dispositivos y sitios a otro perfil, o quítales el perfil, y después elimínalo.

### Volver a dejar un dispositivo solo con ping

En la página **Ajustes** del dispositivo, **Editar configuración** tiene una casilla **Solo ping: borrar las credenciales SNMP propias de este dispositivo** en su paso **Credenciales SNMP**. Borra la cadena de comunidad y el usuario v3 propios del dispositivo al guardar. Existe porque vaciar el campo correcto no es evidente: un dispositivo v3 sigue siendo recorrible mientras exista su usuario, vacíes lo que vacíes.

Borrar las credenciales propias del dispositivo no borra un perfil. Si el dispositivo o su sitio todavía nombran uno, el dispositivo se sigue recorriendo con él; quita también el perfil para que el dispositivo solo reciba ping.

### En bloque

Selecciona dispositivos en la lista **Dispositivos** y usa:

- **Set SNMP Credential Profile** / **Clear SNMP Credential Profile**: asignar un perfil a una selección, o quitárselo.
- **Switch to Probe Polling**: para dispositivos con la anulación con monitor vinculado. Elige una sonda, y cada dispositivo seleccionado recibe ping según su horario a partir de entonces, y se recorre cuando tenga credenciales. Un monitor ya vinculado sigue vinculado; el estado del dispositivo pasa a venir de la sonda.
- **Crear monitores de ping**: para dispositivos con la anulación con monitor vinculado, crea un monitor Ping sobre el nombre de host de cada dispositivo y lo vincula, para que el dispositivo muestre Activo o Caído.

La página **Dispositivos** muestra un aviso cuando el proyecto tiene dispositivos con la anulación con monitor vinculado sin nada vinculado — dispositivos que nada sondea y de los que nada informa — y enlaza a la selección que los corrige.

### Contextos SNMPv3

Un agente puede responder por varios dispositivos en una misma dirección, cada uno en su propio contexto SNMPv3: un chasis Brocade con Virtual Fabrics responde por cada switch lógico en el contexto `VF:` y su ID de fabric. Añade un dispositivo por switch lógico en esa dirección, con SNMP v3, y define en cada uno su **Contexto SNMP v3** en su página **Ajustes**; un dispositivo sin contexto se sondea en el contexto predeterminado del agente. El contexto es del dispositivo, no de sus credenciales, así que vale con cualquier perfil de credenciales que use el dispositivo. Lo mismo ocurre con su **Puerto SNMP**, salvo que se deje en 161.

Una sonda anterior a los contextos SNMPv3 sondearía el contexto predeterminado en su lugar, así que hasta que se actualice solo hace ping a ese dispositivo. Cada trap SNMPv3 también nombra su contexto y solo se dispara en el dispositivo sondeado en ese contexto; un trap en un contexto en el que no se sondea ningún dispositivo se registra como no asociado.

## Valores predeterminados de monitoreo del sitio

Un [sitio de red](/docs/monitor/network-sites#valores-predeterminados-de-monitoreo) lleva dos valores predeterminados para sus dispositivos. Su **Sonda predeterminada** se copia en un dispositivo creado en el sitio, o movido a él, sin sonda propia. Su **Perfil de credenciales SNMP predeterminado** se lee en cada sondeo de un dispositivo del sitio que no tiene credenciales propias. Define los dos en un sitio y un dispositivo de ese sitio se puede añadir solo con su dirección, y recibe ping y se recorre desde su primer sondeo. La guía de sitios explica hasta dónde baja cada valor predeterminado por el árbol de sitios.

## La anulación con monitor vinculado

Hay equipos que ninguna sonda puede alcanzar ni sondear con ping de forma útil: un dispositivo detrás de un NAT, un appliance cuya salud se juzga mejor con una comprobación HTTP, un servicio cuya señal real es una comprobación de puerto. Para esos, **Editar configuración** en la página **Ajustes** del dispositivo ofrece un **Método de monitoreo**:

| Método | Qué significa |
| --- | --- |
| **Sonda** | El predeterminado. La sonda asignada le hace ping según su horario, y lo recorre por SNMP cuando tiene credenciales. |
| **Monitor vinculado** | El estado de un monitor existente es el estado de este dispositivo. |

Pasar un dispositivo a **Monitor vinculado** detiene su sondeo. La sonda, el intervalo y el interruptor de sondeo salen de la tarjeta **Sondeo y recopilación de datos**, los resultados de sondeo anteriores del dispositivo se borran, y su estado viene del monitor que vincules. Vincular uno es opcional: hasta entonces, el dispositivo muestra **Pendiente**, marcado con **Sin monitor**.

Volver a **Sonda** restablece el sondeo y pide una sonda. Un monitor que estaba vinculado sigue vinculado y sigue alertando; solo deja de decidir el estado del dispositivo.

La mayoría de los dispositivos no lo necesitan. Cada dispositivo sondeado por una sonda ya tiene un estado de accesibilidad, así que no hace falta vincular un monitor Ping para tenerlo; vincula un monitor cuando quieras los incidentes de ese monitor.

## Sondeo y recopilación de datos

El sondeo se configura en la página **Ajustes** del dispositivo, en la tarjeta **Sondeo y recopilación de datos** (**Editar sondeo**). Los valores predeterminados sirven para un dispositivo nuevo, que no necesita ajustes:

| Ajuste | Descripción | Predeterminado |
| --- | --- | --- |
| Sonda | La sonda que sondea el dispositivo. | Se fija al añadir el dispositivo |
| Sondeo habilitado | La sonda sondea el dispositivo según el horario de abajo. Desactívalo para pausar el sondeo sin eliminar el dispositivo. Mientras está desactivado, el dispositivo no tiene estado y su sitio lo deja fuera. | Activado |
| Intervalo de sondeo (minutos) | Con qué frecuencia la sonda sondea el dispositivo. Al menos 1 minuto. | 5 |
| Recorrer interfaces | Recorrer las tablas de interfaces (IF-MIB) en cada sondeo: estado, ancho de banda, uso y errores de cada puerto, más los vecinos LLDP y CDP para el mapa. Mientras está desactivado, el dispositivo no tiene recuento de interfaces. | Activado |
| Recopilar endpoints conectados | Recorrer también las tablas ARP y de reenvío del puente para encontrar lo que está conectado al dispositivo: terminales de punto de venta, impresoras, teléfonos, portátiles. A partir de una tabla ARP también rellena la dirección MAC de los dispositivos registrados en esas direcciones. Cuesta recorridos adicionales en cada sondeo. | Desactivado |
| Plantilla de recopilación de OID | Una lista de OID compartida y con nombre que el dispositivo recopila. Editar la plantilla cambia cada dispositivo vinculado en su siguiente sondeo. | Ninguna |
| OID de salud específicos del dispositivo | OID adicionales que solo este dispositivo recopila, además de los de su plantilla. | Ninguno |
| Aplicar automáticamente la plantilla de salud del fabricante | Cuando se reconoce el fabricante del dispositivo y su propia lista de OID está vacía, rellenar la lista con la plantilla del fabricante en el siguiente sondeo. | Desactivado; activado en los dispositivos que importa el descubrimiento |
| Device-Specific SNMP Tables | [Tablas SNMP](#tablas-snmp) adicionales que solo este dispositivo recorre, además de las de su plantilla. Una tabla con la misma clave que una tabla de la plantilla la sustituye en este dispositivo. | Ninguna |

Todo lo que va de **Recorrer interfaces** hacia abajo necesita credenciales SNMP: en un dispositivo solo con ping, esos ajustes se guardan y no tienen ningún recorrido al que aplicarse.

Una sonda sondea hasta `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` dispositivos a la vez, 25 de forma predeterminada, y pide más en cuanto tiene sitio, así que cada dispositivo se sondea en su intervalo por grande que sea la flota. El siguiente sondeo de un dispositivo se cuenta desde medio minuto antes del anterior, así que está pendiente cuando la sonda pregunta esos minutos después, en cualquier momento del minuto en que pregunte. Cuando hay más dispositivos pendientes de los que la sonda puede sondear, su **Estado** muestra **Con retraso** y su página muestra **Sondeos de dispositivos de red**: [Una sonda va con retraso](/docs/probe/custom-probe#una-sonda-va-con-retraso) explica cómo ponerla al día. La sonda sondea primero los dispositivos que más tiempo llevan esperando, y un dispositivo que espera su turno no se da por desconectado: sus monitores conservan su estado hasta que llega su sondeo (consulta [Un dispositivo cada vez](#un-dispositivo-cada-vez)).

### Recorrido de interfaces

Con **Recorrer interfaces** activado y credenciales encontradas, cada sondeo sigue en cada interfaz su estado operativo y administrativo, los bits de entrada y salida, el uso y los errores. El mismo recorrido recopila los vecinos LLDP y CDP para el mapa. Los vecinos, y el modelo, el número de serie y el firmware que se leen de ENTITY-MIB, solo cambian cuando alguien mueve un cable o cambia hardware, así que la sonda los lee en el primer sondeo de un dispositivo, después una vez por hora, y de nuevo en el primer sondeo después de que el dispositivo se reinicie o responda con otro nombre de sistema, otra descripción u otro `sysObjectID`; los sondeos intermedios conservan lo último que leyó. Un dispositivo con **Recopilar endpoints conectados** activado lee sus vecinos en cada sondeo.

Silencia una interfaz en la página **Interfaces** del dispositivo, para un puerto de laboratorio o un enlace desconectado a propósito, y sigue en el inventario pero sale de las alertas y las métricas. Un recorrido fallido nunca borra a medias lo recopilado: la última instantánea de interfaces se mantiene, y el dispositivo se marca con **SNMP fallando** para que nadie la tome por actual.

### Plantillas de salud de fabricantes

En el editor **OID de salud**, **Plantilla de salud del fabricante** aplica un conjunto predefinido de OID para el fabricante del dispositivo. Muchas plantillas también traen [tablas SNMP](#tablas-snmp), que se añaden con **Add a Vendor's Tables** en el editor **Tablas SNMP**.

| Plantilla del fabricante | OID de salud | Tablas SNMP |
| --- | --- | --- |
| Generic (Host Resources MIB) | Carga de CPU, RAM total y disponible, carga media | Núcleos de CPU (una fila por núcleo, como sea que la plataforma los numere) |
| Arista EOS | Carga de CPU, carga media, RAM total y disponible | — |
| Brocade Fabric OS (SAN switches) | Estado del switch, versión del firmware, CPU, memoria | Estado del switch, sensores (temperatura, ventiladores, fuentes de alimentación), unidades reemplazables (FRU) |
| Cambium Networks cnMatrix | CPU, RAM, flash, temperatura, tensión de alimentación | Ventiladores, puertos PoE, fuente de alimentación redundante |
| Cambium Networks Enterprise Wi-Fi (cnPilot, XV, XE, XH) | CPU, memoria libre, clientes Wi-Fi, conexión con cnMaestro | Radios Wi-Fi (banda, canal, ancho, potencia de transmisión, clientes, ruido de fondo, tiempo de aire, estado), SSID |
| Cisco IOS / IOS-XE | CPU, memoria usada y libre, temperatura, estado de los ventiladores, estado de las fuentes | — |
| Cisco MDS 9000 (SAN switches) | CPU, memoria | Fuentes de alimentación, módulos, bandejas de ventiladores, VSAN |
| Dell Force10 / OS9 | CPU, memoria | — |
| Extreme Networks EXOS / Switch Engine | CPU, temperatura, alarma de sobretemperatura, estado de la alimentación | Fuentes de alimentación, ventiladores, memoria por ranura, miembros de la pila |
| Extreme Networks Fabric Engine / VOSS | Sesión vIST, número de I-SID | Adyacencias de fabric (IS-IS) nombradas por vecino, CPU y memoria por ranura, sensores de temperatura, ventiladores, fuentes de alimentación |
| Extreme Networks IQ Engine (HiveOS) Access Points | CPU, memoria, clientes Wi-Fi, temperatura | Radios Wi-Fi (canal, potencia de transmisión, ruido de fondo), SSID |
| Extreme Networks Wireless Controller (XIQ-C, ExtremeWireless) | Puntos de acceso, puntos de acceso activos, clientes Wi-Fi | Puntos de acceso (estado, clientes, dirección, software), radios Wi-Fi (banda, canal, ancho, ruido de fondo, tiempo de aire ocupado), WLAN (SSID, clientes) |
| Fortinet FortiGate | CPU, memoria, disco | — |
| HPE / Aruba ProCurve | CPU, memoria total y libre | — |
| HPE Aruba Instant (AOS 8) | Nombre del clúster, versión de firmware, conductor | Puntos de acceso (estado, modelo, CPU, memoria), radios Wi-Fi nombradas por punto de acceso (canal, potencia de transmisión, ruido de fondo, uso, clientes, estado), SSID (clientes) |
| HPE Aruba Mobility Controller (AOS 8) | Puntos de acceso, clientes Wi-Fi, rol del controlador | Puntos de acceso (estado, modelo, grupo de AP), radios Wi-Fi nombradas por punto de acceso (banda, canal, potencia de transmisión, uso, clientes, modo), SSID (clientes, puntos de acceso activos y caídos), procesadores, memoria |
| Huawei VRP | CPU, memoria, temperatura | — |
| Juniper Junos | CPU, búfer de memoria, temperatura | — |
| MikroTik RouterOS | Carga de CPU, temperatura, tensión | — |
| Palo Alto PAN-OS | CPU de gestión, uso de sesiones, sesiones activas | — |
| Sophos Firewall (SFOS / XGS) | Memoria, disco, swap, estado de HA y estado del par, servicio IPsec, temperatura de CPU (SFOS v22 y posteriores) | Túneles IPsec (el estado requiere SFOS v20 y posteriores), núcleos de CPU |
| TP-Link Omada Access Points (EAP) | Clientes Wi-Fi | — |
| Ubiquiti EdgeOS / EdgeSwitch / UniFi Switches | Carga de CPU, RAM total y disponible | — |
| Ubiquiti UniFi Access Points | Estado aislado, carga media, RAM total y disponible | Radios Wi-Fi (banda, tiempo de aire), SSID (banda, canal, clientes, potencia de transmisión, calidad de conexión), núcleos de CPU |

Los OID de la plantilla se copian en la lista propia del dispositivo, donde puedes recortarlos o ampliarlos. Una vez que el primer recorrido identifica al fabricante, la vista general del dispositivo ofrece la plantilla correspondiente mientras añada algo, y **Añadir comprobaciones de salud** la añade con un clic. La coincidencia lee el `sysObjectID` del dispositivo, y su `sysDescr` cuando un mismo número de empresa aloja dos sistemas operativos: Extreme Fabric Engine en hardware universal informa el mismo número de empresa (1916) que EXOS, y solo su descripción (`…-FabricEngine (9.0.4.0)`) los distingue. Los puntos de acceso UniFi se distinguen igual de los routers de Ubiquiti (`U6-Pro 6.6.50.15098`), también cuando un firmware antiguo responde con la rama de Net-SNMP, y los puntos de acceso IQ Engine de los switches Aerohive que comparten su rama (`AP230, HiveOS 8.2r1`).

Los dispositivos con **Aplicar automáticamente la plantilla de salud del fabricante** activado reciben los OID y las tablas de la plantilla en su primer sondeo: los dispositivos que trae una regla de importación automática, y los importados desde **Revisar resultados** con su interruptor de plantilla del fabricante activado, que lo está salvo que lo desactives. Para dar su plantilla a muchos dispositivos a la vez, como una flota descubierta antes de que existiera el interruptor, selecciónalos en la lista **Dispositivos** y usa **Aplicar plantilla del fabricante** (consulta [Cambiar muchos dispositivos a la vez](#cambiar-muchos-dispositivos-a-la-vez)).

Aplicar una plantilla del fabricante es una copia única: nada se propaga cuando la plantilla cambia. Para más de un dispositivo, usa mejor una **Plantilla de recopilación de OID**; las plantillas de fabricantes se ofrecen como punto de partida al crear una.

### Plantillas de recopilación de OID

Una **Plantilla de recopilación de OID** (**Red → Ajustes → Plantillas de recopilación de OID**) es una lista de OID con nombre, normalmente el de un tipo de dispositivo como «Cisco Catalyst 9300», a la que se vinculan tantos dispositivos como quieras. El vínculo es vivo, no una copia: la lista de OID de un dispositivo se arma en cada sondeo, así que editar una plantilla cambia lo que cada dispositivo vinculado recopila en su siguiente sondeo, sin paso de sincronización.

Antes de crear una, comprueba que la necesitas. Los bits de entrada y salida por puerto, el estado operativo, el uso y los errores por segundo se recopilan de cada puerto en cada sondeo sin ningún OID (consulta [Recorrido de interfaces](#recorrido-de-interfaces)), y ya se pueden alertar por puerto. Las plantillas son para lo que no es por puerto: CPU, memoria, temperatura, ventiladores, fuentes de alimentación, pares BGP.

Si vienes de Zabbix:

| Zabbix | OneUptime |
| --- | --- |
| Template | Plantilla de recopilación de OID |
| Item | Un OID de esa plantilla |
| Regla de descubrimiento «Network interfaces by SNMP» con prototipos de items | Integrado y siempre activo para los contadores de interfaces: nada que escribir |
| Trigger | Criterios del monitor |
| Prototipo de trigger, uno por interfaz descubierta | Un criterio con **Interfaz** en `*`, que se reparte por puerto |
| Regla de descubrimiento sobre cualquier otra tabla SNMP (túneles, radios, ventiladores) con prototipos de items | Una [tabla SNMP](#tablas-snmp) en la plantilla |
| Prototipo de trigger sobre una tabla así | Un criterio SNMP Table Value o SNMP Table Row Is Unhealthy con **Row** en `*` |
| Grupo de hosts | Etiquetas |
| Acción «Link template on host discovery» | La **Plantilla de recopilación de OID** de una regla de importación automática |
| Acción sobre un grupo de hosts («alertar en cada switch») | Una [política de alertas](#políticas-de-alertas) |

Un OID de una plantilla se recopila tal como está escrito, así que un OID que nombra una fila de una tabla (`…ifSpeed.3`) solo recopila esa fila, sea lo que sea lo que haya en el índice 3 el día del sondeo. Todo lo que es una lista — túneles, radios, ventiladores, vecinos — va en una [tabla SNMP](#tablas-snmp), que recorre cada fila y sigue las filas a medida que aparecen y desaparecen. Los datos de interfaz por puerto no necesitan ninguna de las dos cosas: el recorrido de interfaces registra como series el estado operativo, los bits de entrada y salida por segundo, el uso y una tasa combinada de errores por segundo. Los errores por sentido, los descartes, el estado administrativo y la velocidad del enlace van al inventario de interfaces del dispositivo, pero no son series y no se pueden alertar.

Hay tres formas de vincular dispositivos, y en una flota que el descubrimiento sigue encontrando, la tercera es la que más importa:

- Un dispositivo cada vez, en la tarjeta **Sondeo y recopilación de datos** del dispositivo.
- En bloque, seleccionando dispositivos en la lista **Dispositivos** y usando **Definir plantilla de recopilación de OID**. La columna **Plantilla** de la lista muestra qué dispositivos están vinculados a qué.
- Automáticamente, definiendo una plantilla de recopilación de OID en una regla de importación automática, para que cada dispositivo que importa un escaneo quede vinculado en el momento de crearse.

Un dispositivo recopila primero los OID de su plantilla y después sus propios **OID de salud específicos del dispositivo**. Cuando los dos nombran el mismo OID se recopila una vez, y prevalecen el nombre y la descripción del dispositivo; las entradas de la plantilla conservan su lugar, así que los añadidos propios del dispositivo nunca pueden desplazarlas.

| Límite | Valor |
| --- | --- |
| OID de salud que sondea un dispositivo | 200 |
| OID en una plantilla | 150 |
| OID propios de un dispositivo vinculado | 50 |
| OID propios de un dispositivo no vinculado | 200 |

Los límites se suman, así que un dispositivo vinculado nunca puede sondear más de 200 OID. Superarlos es un error de validación al guardar, nunca un recorte silencioso al sondear, y vincular un dispositivo que ya tiene más de 50 OID propios se rechaza con un mensaje que dice cuántos quitar.

Una plantilla a la que todavía hay dispositivos vinculados no se puede eliminar. Desvincúlalos primero, por ejemplo con la acción masiva **Quitar plantilla de recopilación de OID**, para que una eliminación nunca detenga en silencio la recopilación de toda una flota.

### OID personalizados

Añade los OID que quieras recopilar en cada sondeo, en una plantilla o como añadidos propios del dispositivo:

| Campo | Descripción | Obligatorio |
| --- | --- | --- |
| OID | El OID numérico, como 1.3.6.1.2.1.1.1.0. | Sí |
| Nombre | Un nombre descriptivo para el OID, como sysDescr. | No |
| Descripción | Lo que representa el OID. | No |

Los valores recopilados se grafican en la página **Métricas** del dispositivo, y los criterios **Valor del OID SNMP**, **OID SNMP presente** y **Tasa del OID SNMP (por segundo)** alertan sobre ellos. Un contador (Counter32 o Counter64) solo crece, así que alerta sobre lo rápido que ha crecido desde el sondeo anterior. El selector de OID de esos criterios lista los OID que recopila el dispositivo elegido, los de su plantilla y los suyos, así que no hay nada que escribir.

Las listas largas de OID se reparten en varias solicitudes SNMP GET para que cada una quepa en un datagrama UDP. Si mantenías cortas tus listas de OID porque una versión antigua daba por desconectado un dispositivo que respondía `tooBig`, ya no hace falta.

### Encontrar OID con un recorrido SNMP

La página **Recorrido SNMP** de un dispositivo, en **Más** dentro de su menú, lista cada OID al que responde el dispositivo, con su tipo, su valor y, cuando OneUptime conoce la MIB, su nombre. Es el `snmpwalk` que de otro modo ejecutarías desde la red de la sonda, ejecutado por la propia sonda del dispositivo con las credenciales que OneUptime guarda para él, que nunca llegan a tu navegador.

Escribe un OID numérico en **OID inicial** o pulsa uno de los puntos de partida que hay debajo: **Todo**, **Sistema**, **Interfaces**, **Recursos del host** o **Específico del fabricante**. Después pulsa **Recorrer**. La sonda recoge el recorrido en diez segundos y envía una solicitud cada vez, como máximo 1000 OID en como máximo 45 segundos, así que un recorrido nunca satura el dispositivo. Si queda más por leer, **Continuar el recorrido** lee los 1000 siguientes desde donde se detuvo. Cada dispositivo admite un solo recorrido a la vez, y sus recorridos se conservan dos días.

Cada fila indica dónde se conoce su OID: un valor que recopila una plantilla de salud de un fabricante, una columna de la tabla SNMP de una plantilla de fabricante, un contador que el recorrido de interfaces ya grafica para cada puerto, o un OID bajo la MIB de su fabricante. Desde una fila:

- **Recopilar** añade el OID a los **OID de salud específicos del dispositivo**: cada sondeo lo recopila desde el siguiente, y la página **Métricas** del dispositivo lo grafica. En un dispositivo vinculado a una plantilla de recopilación de OID, el menú de la fila puede añadirlo a la plantilla en su lugar, para cada dispositivo que la usa.
- **Crear una alerta**, que aparece cuando el OID ya se recopila, abre un nuevo monitor de dispositivo de red para el dispositivo con un criterio sobre el OID. Un contador empieza con **Tasa del OID SNMP (por segundo)** y un indicador con **Valor del OID SNMP**, ambos por encima de un umbral que fijas tú; un tiempo de actividad alerta por debajo de diez minutos (el dispositivo se reinició) y cualquier otro valor cuando cambia respecto al leído.
- **Copiar OID**, en el menú de la fila, copia el OID.

**Descargar**, junto al resumen del recorrido, guarda lo que leyó el recorrido como un archivo: **Texto de snmpwalk (.txt)**, un OID por línea tal como lo imprime `snmpwalk -On`, que lee cualquier herramienta SNMP y el soporte de cualquier fabricante, u **Hoja de cálculo CSV (.csv)**, con el nombre, la MIB, el tipo y el valor de cada OID. El archivo contiene cada OID que leyó el recorrido, incluidos los recorridos continuados, muestre lo que muestre el filtro, y lleva el nombre del dispositivo, del subárbol y de la hora en que se guardó. Quien puede leer el último recorrido del dispositivo puede descargarlo.

Un recorrido que falla dice por qué y qué revisar: un dispositivo que no responde (SNMP desactivado, UDP 161 bloqueado o, en v1 y v2c, una cadena de comunidad incorrecta, que un agente ignora sin decir nada), un usuario, una contraseña o un protocolo de SNMPv3 que el dispositivo rechazó, o una parte del árbol que la vista SNMP de las credenciales deja fuera. Un recorrido que se detiene a medias conserva lo que leyó. Recorrer necesita el permiso **Create Network Device Diagnostic** y una sonda lo bastante reciente para recorrer SNMP: con una más antigua, la página te pide que la actualices.

### Recorrer muchos dispositivos a la vez

Cuando un valor importa en toda una flota, como la CPU de cada router o la temperatura de cada switch de un sitio, recorre los dispositivos juntos en lugar de una página de dispositivo tras otra. Selecciónalos en la lista **Dispositivos**, marcando filas o seleccionando todos los que coinciden con los filtros, y usa **Recorrido SNMP** en **Acciones masivas**. O pulsa **Comparar con otros dispositivos** en el menú de un OID en la propia página **Recorrido SNMP** de un dispositivo: la página se abre con ese dispositivo elegido y ese OID como punto de partida, y tú añades el resto. La página también está en **Red → Avanzado → Recorrido SNMP**, donde eliges los dispositivos uno a uno o todos los que tienen una etiqueta.

Cada dispositivo se recorre como lo hace su propia página: desde su propia sonda, con las credenciales SNMP que OneUptime guarda para él (v1, v2c o v3, del dispositivo, de su perfil de credenciales o de su sitio), como máximo 1000 OID por dispositivo. Se recorren hasta 50 dispositivos a la vez. Empieza en un OID para comprobar ese valor en cada dispositivo, o en un subárbol para comparar lo que los dispositivos exponen bajo él. La respuesta de cada dispositivo aparece en cuanto llega, y la página espera hasta cinco minutos a la sonda más lenta.

Los resultados listan cada OID al que respondió algún dispositivo, un OID por fila:

- **Respondido por** indica cuántos de los dispositivos cuyo recorrido llegó al OID responden a él, y se despliega con el valor propio de cada dispositivo. Un dispositivo cuyo recorrido se detuvo en su límite antes del OID nunca se cuenta como un dispositivo que no lo tiene.
- Un valor que es igual en todos los dispositivos se muestra una vez; los números que difieren se muestran como el más bajo y el más alto, y el texto que difiere como cuántos valores distintos hay.
- **Solo los OID a los que algunos dispositivos no responden**, junto al filtro, deja solo los OID que una parte de la flota no tiene.
- **Recopilar en 12 dispositivos** añade el OID a cada dispositivo que responde a él y aún no lo recopila, como hace **Recopilar** en un dispositivo: una vez por dispositivo, nunca dos, y un dispositivo que lo rechaza, porque su lista está llena por ejemplo, se nombra con el motivo mientras los demás siguen adelante. Cuando esos dispositivos están vinculados a una plantilla de recopilación de OID, el menú de la fila puede añadir el OID a la plantilla en su lugar, para cada dispositivo que la usa.

Encima de los resultados, cada dispositivo que no se recorrió por completo aparece con el motivo y lo que hay que corregir: sin sonda, sin credenciales SNMP, credenciales rechazadas, sin respuesta o sin informe de su sonda. El nombre de un dispositivo abre su propia página **Recorrido SNMP** en este recorrido suyo, donde **Continuar el recorrido** sigue leyendo y **Crear una alerta** abre un nuevo monitor. **Descargar CSV** guarda cada OID de cada dispositivo en un solo archivo, con el nombre del dispositivo en la primera columna. La dirección de la página conserva los dispositivos y el OID, así que al recargar o abrir un enlace compartido se abre el mismo recorrido, y los recorridos se conservan dos días.

### Tablas SNMP

Parte de lo que sabe un dispositivo es una lista: una fila por túnel IPsec, radio Wi-Fi, SSID, vecino de fabric, ventilador o fuente de alimentación. Una tabla SNMP se define por sus columnas, y cada fila se recorre en cada sondeo, así que un túnel que se añade, se renombra o se elimina se sigue sin que nadie edite nada.

| Campo | Qué hace |
| --- | --- |
| Nombre y clave | Cómo se llama la tabla. La clave (letras, dígitos y guiones bajos, formada a partir del nombre si se deja vacía) es lo que usan los criterios, las métricas y las variables de plantilla, así que renombrar una tabla nunca rompe una alerta. |
| Tipo | Qué son las filas: túneles VPN, puntos de acceso Wi-Fi, radios Wi-Fi, SSID Wi-Fi, vecinos de enrutamiento, hardware o genérico. Los tipos Wi-Fi alimentan la [página Wi-Fi](#la-pestaña-wi-fi) del dispositivo. |
| Columnas | Los OID de columna que se recopilan (el OID de la entrada de la tabla más el número de columna, como `1.3.6.1.4.1.2604.5.1.6.1.1.1.1.9` para el estado de un túnel de Sophos), cada uno con un nombre y, opcionalmente, una unidad, un rol (estado, banda, canal, ancho de canal, potencia de transmisión, clientes, ruido de fondo, uso, SSID), etiquetas de valores y valores sanos. |
| Nombres de fila | Columnas opcionales cuyos valores nombran cada fila, como el nombre de conexión de un túnel. Sin ellas, las filas se nombran por su índice. Un nombre puede venir de una tabla hermana que comparte el índice (Fabric Engine nombra las adyacencias IS-IS a partir de `rcIsisAdjHostName`), o de una tabla padre cuyo índice empieza el de esta (Aruba Instant nombra cada radio por su punto de acceso). Una tabla indexada por un nombre (ArubaOS indexa sus SSID por el SSID) se nombra por su índice decodificado. |
| Límite de filas | Cuántas filas se conservan: 100 por defecto, 250 como máximo. |

Los números se leen como números, y el texto que empieza por un número se lee como ese número (`"36"`, `"-95 dBm"`, `"80MHz"`), porque muchos fabricantes ponen números en cadenas. Pon el tipo de valor de una columna en **Text only** para los valores que solo parecen numéricos. Las **Value labels** convierten códigos en palabras (`0=inactive, 1=active`): el valor bruto sigue siendo lo que se grafica y se compara, la etiqueta lo que se muestra. Los **Healthy values** (`1`) dicen qué valores significan que todo va bien: colorean la fila en la página **Tablas SNMP** del dispositivo y alimentan el criterio **Fila de la tabla SNMP con problemas**.

Algunas columnas de las plantillas de fabricantes también **ajustan** el número que leen, para MIB que guardan un valor en una unidad propia: ArubaOS informa la potencia de transmisión duplicada (se lee × 0.5), Aruba Instant el ruido de fondo sin su signo (× −1), Aerohive el ruido de fondo más 256 (− 256), y el controlador de Extreme el ancho de canal en pasos de 20 MHz (× 20). El número ajustado es lo que se muestra, se grafica y se compara, así que **Noise Floor Mayor que -80** significa lo mismo en todos los fabricantes, y el editor de tablas muestra la cuenta bajo la columna.

Las tablas vienen de una [plantilla de recopilación de OID](#plantillas-de-recopilación-de-oid), compartida por cada dispositivo vinculado (hasta 10 tablas), o del propio dispositivo en **Device-Specific SNMP Tables** (hasta 10 más). Se combinan por clave en cada sondeo, primero la plantilla, y una tabla del dispositivo con la misma clave sustituye a la de la plantilla. Los dos editores ofrecen **Add a Vendor's Tables**.

La sonda recorre cada columna como un subárbol, dentro de un presupuesto de 30 segundos que comparten todas las tablas del dispositivo. Una tabla que no se puede recorrer dice por qué y nunca hace fallar el sondeo: la página **Tablas SNMP** del dispositivo conserva sus últimas filas buenas e indica que el último recorrido falló, mientras que los criterios solo juzgan lo que produjo este recorrido, así que un tiempo de espera agotado nunca se toma por una tabla vacía. Cada celda numérica se registra como la métrica `oneuptime.monitor.snmp.table.value`, con los atributos `snmpTableKey`, `snmpTableName`, `snmpTableColumn`, `snmpTableColumnOid`, `snmpTableRow` y `snmpTableRowIndex`, así que un panel puede graficar el estado de cada túnel o la potencia de transmisión de cada radio, y un monitor de métricas puede agrupar por `snmpTableRow`.

### La pestaña Wi-Fi

Un dispositivo cuyo recorrido incluye una tabla Wi-Fi — puntos de acceso, radios o SSID, tal como los traen las plantillas Wi-Fi de los fabricantes — obtiene una página **Wi-Fi**. Se abre con los puntos de acceso activos (en un controlador), las radios encendidas, los clientes y los SSID, y luego lista cada punto de acceso que gestiona un controlador con su estado, sus radios y sus clientes; cada radio con su banda, canal, frecuencia, ancho de canal, potencia de transmisión, clientes, ruido de fondo y tiempo de aire; y cada SSID con su banda y sus clientes. Las columnas se encuentran por su rol, así que las tablas de cualquier fabricante que etiqueten sus columnas se muestran igual.

Los fabricantes reparten estos datos de forma distinta, y la página los vuelve a juntar:

- La frecuencia se calcula a partir de la banda y el canal con el plan de canales 802.11 (2.4, 5 y 6 GHz). Un controlador que informa la frecuencia donde su MIB dice canal (el de Extreme) se lee al revés.
- Una radio que no informa banda se ubica por su canal: de 1 a 14 es 2.4 GHz, de 32 a 177 es 5 GHz, y un número que solo usa 6 GHz (37, 53, 181…) es 6 GHz.
- UniFi informa el canal, la potencia de transmisión y los clientes por SSID: una radio los toma de los SSID de su banda.
- Aruba cuenta los clientes por radio: los clientes de un punto de acceso son los de sus radios.
- Una interfaz que no emite ninguna red (IQ Engine lista cada interfaz, con N/A en esas) no se lista como SSID.
- Una red que un punto de acceso usa para sí mismo no es un SSID, así que ni se lista ni se cuenta: el enlace mesh inalámbrico de UniFi (`vwire-…`) y su red para adoptar nuevos dispositivos UniFi (`element-…`), y los servicios WDS y mesh de un controlador Extreme. Un SSID oculto que hayas creado tú se lista como cualquier otro.

En un dispositivo que todavía no informa Wi-Fi, la página nombra la plantilla de su fabricante, encontrada a partir del último sondeo igual que la aplicación automática, y la aplica con **Aplicar plantilla**; las radios aparecen después del siguiente sondeo.

### Fabricantes de Wi-Fi compatibles

Lo que cada fabricante de Wi-Fi informa por SNMP, y lo que solo tiene su nube:

| Fabricante | Puntos de acceso y controladores | Plantilla del fabricante | Leído por SNMP | Requiere la API en la nube del fabricante (no desarrollado) |
| --- | --- | --- | --- | --- |
| Cambium Networks | Puntos de acceso Wi-Fi empresariales (cnPilot, XV, XE, XH) | Cambium Networks Enterprise Wi-Fi (cnPilot, XV, XE, XH) | Banda, canal, ancho, potencia de transmisión, clientes, ruido de fondo, tiempo de aire y estado de cada radio; SSID; CPU, memoria | Vistas de flota en cnMaestro |
| Ubiquiti UniFi | Puntos de acceso UniFi (UAP, U6, U7, UK) | Ubiquiti UniFi Access Points | Banda y tiempo de aire de cada radio; canal, clientes y potencia de transmisión de cada SSID; CPU por núcleo, memoria | Datos por cliente y vistas por sitio en la aplicación UniFi Network |
| HPE Aruba | Clústeres Instant (AOS 8), a través de su controlador virtual | HPE Aruba Instant (AOS 8) | Estado, CPU y memoria de cada punto de acceso; canal, potencia de transmisión, ruido de fondo, uso, clientes y estado de cada radio; SSID con clientes | — |
| HPE Aruba | Mobility Controllers (AOS 8) | HPE Aruba Mobility Controller (AOS 8) | Estado de cada punto de acceso gestionado; banda, canal, potencia de transmisión, uso y clientes de cada radio; SSID con clientes; CPU y memoria del controlador | — |
| HPE Aruba | Puntos de acceso con AOS 10, gestionados por Aruba Central | — | Accesibilidad (ping) | Radios, SSID y clientes: la API de Aruba Central |
| Extreme Networks | Puntos de acceso IQ Engine (HiveOS) | Extreme Networks IQ Engine (HiveOS) Access Points | Canal, potencia de transmisión y ruido de fondo de cada radio; SSID; CPU, memoria, clientes, temperatura | Vistas de clientes y de flota en ExtremeCloud IQ |
| Extreme Networks | ExtremeCloud IQ Controller (antes Extreme Campus Controller) y controladores ExtremeWireless | Extreme Networks Wireless Controller (XIQ-C, ExtremeWireless) | Estado y clientes de cada punto de acceso; banda, canal, ancho, ruido de fondo y tiempo de aire ocupado de cada radio; WLAN con clientes | — |
| TP-Link | Puntos de acceso Omada (EAP) | TP-Link Omada Access Points (EAP) | El número de clientes, en firmware con la MIB de clientes EAP de TP-Link | Radios, canales y SSID: la API de Omada Controller |
| Juniper | Puntos de acceso Mist | — | Accesibilidad (ping); puntos de acceso que caen y vuelven, mediante los webhooks de Mist | Todo lo demás: la API en la nube de Mist |

Las plantillas se emparejan a partir del `sysObjectID` y el `sysDescr` de cada dispositivo, así que la aplicación automática, **Según el fabricante de cada dispositivo** de la acción masiva **Aplicar plantilla del fabricante** y la página Wi-Fi las eligen sin que se lo digas, salvo la de TP-Link, que aplicas tú. Para activar SNMP, por fabricante:

- **Cambium**: en cnMaestro, SNMP se configura por grupo de AP (Configuration → Wi-Fi Profiles → AP Groups → Management → SNMP), con una comunidad v2c o un usuario v3. Añade cada punto de acceso.
- **Ubiquiti UniFi**: activa SNMP en la aplicación UniFi Network, que lo configura en los dispositivos que gestiona. Añade cada punto de acceso.
- **HPE Aruba Instant**: activa SNMP para el clúster y añade la dirección de su controlador virtual como un único dispositivo; responde por cada punto de acceso.
- **HPE Aruba Mobility Controller**: añade el controlador; los puntos de acceso de campus no responden a SNMP por sí mismos.
- **Extreme IQ Engine**: activa SNMP en la política de red que ExtremeCloud IQ envía a los puntos de acceso, y añade cada punto de acceso.
- **Extreme Wireless Controller**: activa SNMP en los ajustes de administración del controlador y añade el controlador.
- **TP-Link Omada**: activa SNMP para el sitio en Omada Controller (Network Config → SNMP), añade los puntos de acceso, y aplica la plantilla desde su página de Ajustes o con **Aplicar plantilla del fabricante**.
- **Juniper Mist**: los puntos de acceso Mist no responden a SNMP. Añádelos como dispositivos solo con ping para la accesibilidad, y envía el webhook `device-updowns` de Mist a un [monitor de solicitudes entrantes](/docs/monitor/incoming-request-monitor) para que un punto de acceso que se desconecta se convierta en un incidente.

La tabla de un controlador conserva hasta 250 filas: en un controlador con más de 250 puntos de acceso o radios, el resto no se lista, y la tabla lo indica. Sus recuentos de puntos de acceso y de clientes son OID de salud, así que cuentan todo.

### Transceptores

Los ópticos SFP, SFP+, SFP28 y QSFP de los puertos de un dispositivo se leen en cada sondeo que recorre las interfaces: no hay nada que activar ni ninguna plantilla que aplicar. De cada óptico, OneUptime guarda:

- Qué es: fabricante, número de pieza, número de serie, revisión, tipo y longitud de onda, tal como los informa el óptico. Los ópticos de terceros (FS.com, FLEXOPTIX, Carritech y los demás) se leen igual que los del fabricante del switch.
- Sus lecturas: temperatura, tensión de alimentación, corriente de polarización del láser, y potencia transmitida y recibida, de su monitorización óptica digital (DOM, también llamada DDM). Un QSFP informa la potencia y la polarización por carril.
- Los umbrales propios del dispositivo: los límites bajos y altos de advertencia y de alarma que informa el switch para cada lectura. Un óptico se juzga con esos y con nada más; OneUptime nunca inventa límites propios.
- Un mes de potencia recibida: la media diaria del carril más débil de los últimos 30 días. Un conector sucio, una fibra doblada o un óptico que se desgasta se ven aquí semanas antes de que caiga el enlace.

La página **Interfaces** del dispositivo se abre con una tarjeta **Transceptores**: primero los problemas, luego una fila por óptico con su puerto, qué es, un estado en palabras y sus lecturas. Una lectura que pasa un umbral se colorea y se nombra (**Alarma baja**, **Advertencia alta**), y un pequeño gráfico de la potencia recibida del mes acompaña al valor RX; la fila de un QSFP muestra su peor carril. Haz clic en una fila para ver cada carril frente a cada umbral, la tendencia de la potencia recibida con su mejor día, y la identidad del óptico. Un dispositivo que no informa ningún óptico, con solo puertos de cobre o un agente que no los expone, no muestra la tarjeta.

| Estado | Significa |
| --- | --- |
| Sano | Cada lectura para la que el dispositivo tiene umbrales está dentro de ellos. |
| Advertencia | Una lectura alcanza o supera un umbral de advertencia. |
| Alarma | Una lectura alcanza o supera un umbral de alarma, o el dispositivo señala una pérdida de señal o un fallo del transmisor. |
| No detectado | El puerto tenía un óptico y ya no informa ninguno, mientras el puerto sigue habilitado. La página sigue nombrando lo que había. |
| Sin umbrales | El óptico informa lecturas, pero el dispositivo no informa límites con los que juzgarlas. Alerta sobre ellas con **Lectura del transceptor SNMP**. |
| Detectado | El óptico no informa ningún diagnóstico: lo habitual en los SFP de cobre y los cables de conexión directa. |
| Puerto deshabilitado | El puerto está apagado, así que su láser está apagado a propósito: sus lecturas se muestran pero nunca se juzgan. |

El `sysObjectID` del dispositivo elige de dónde vienen las lecturas: primero la tabla propia del fabricante, donde contiene lo que la estándar no tiene, y ENTITY-SENSOR-MIB como respaldo.

| Dispositivos | Se lee de | Umbrales |
| --- | --- | --- |
| Cisco | CISCO-ENTITY-SENSOR-MIB, asociado a los puertos mediante ENTITY-MIB | Sí |
| Arista | ENTITY-SENSOR-MIB, con los umbrales de ARISTA-ENTITY-SENSOR-MIB | Sí |
| Juniper | JUNIPER-DOM-MIB, con lecturas por carril para ópticos multicarril | Sí |
| HPE Comware y H3C | HH3C-TRANSCEIVER-INFO-MIB | Sí |
| HPE Aruba ProCurve / ArubaOS-Switch | HP-ICF-TRANSCEIVER-MIB | Sí |
| MikroTik RouterOS | MIKROTIK-MIB (`mtxrOpticalTable`), con indicadores de pérdida de señal y fallo del transmisor | No |
| Cambium Networks cnMatrix (4.5 y posteriores) | CAMBIUM-NETWORKS-TRANSCEIVER-MIB | No |
| Brocade Fabric OS | FA-EXT-MIB (`swSfpStatTable`), leído como texto: `-inf` significa que no hay luz | No |
| Cualquier otro dispositivo | ENTITY-SENSOR-MIB (RFC 3433), asociado a los puertos mediante ENTITY-MIB | No |

El primer sondeo lo lee todo. Los siguientes solo leen lo que cambia — las lecturas, y los números de serie que distinguen un óptico sustituido —, y el resto (umbrales, identidad, qué óptico está en qué puerto) se vuelve a leer cuando se inserta, se retira o se sustituye un óptico, y al menos una vez por hora. Un dispositivo sin ninguna de estas MIB cuesta una solicitud por MIB probada. La lectura tiene su propio presupuesto de 20 segundos, y una lectura que agota el tiempo o se corta conserva los últimos ópticos buenos del dispositivo en lugar de darlos por desaparecidos.

Un óptico que falta en un puerto habilitado aparece enseguida como **No detectado** en la página, y cuenta como ausente para las alertas tras dos sondeos seguidos, así que un agente que responde vacío una vez no despierta a nadie. Un óptico retirado de un puerto apagado simplemente se olvida, y una interfaz silenciada conserva su óptico en la página pero nunca genera alertas.

Cada lectura es también una métrica del dispositivo, una serie por puerto y carril, en las unidades que muestra la página: `oneuptime.monitor.snmp.transceiver.temperature` (°C), `oneuptime.monitor.snmp.transceiver.voltage` (V), `oneuptime.monitor.snmp.transceiver.bias.current` (mA), `oneuptime.monitor.snmp.transceiver.tx.power` y `oneuptime.monitor.snmp.transceiver.rx.power` (dBm), con los atributos `interfaceName`, `interfaceIndex` y `lane`. Un panel puede graficar la luz de un enlace durante meses, y un monitor de métricas puede alertar sobre ella.

Una investigación de OneUptime AI sobre un incidente o una alerta de un monitor de dispositivo de red empieza por los ópticos de los puertos implicados: si siguen detectados o no, cada lectura frente a los umbrales del dispositivo y la potencia recibida de las últimas semanas. La IA también puede leer los ópticos de cualquier dispositivo cuando le preguntas por ellos.

### Identidad del dispositivo

Tras el primer recorrido correcto, OneUptime lee el grupo de sistema SNMPv2 y, cuando el dispositivo lo admite, ENTITY-MIB, y rellena la ficha del dispositivo: nombre del sistema, descripción, ubicación, contacto, tiempo en funcionamiento, fabricante, modelo, número de serie y versión de firmware. En los dispositivos FortiGate, Juniper, MikroTik y Sophos, una solicitud más lee de la MIB propia del fabricante lo que ENTITY-MIB deja vacío. El OID de empresa del fabricante (`sysObjectID`) es la huella del dispositivo: nombra al fabricante y elige la plantilla del fabricante correspondiente. Los mismos datos aparecen en el [inventario](/docs/inventory/cmdb-sync#atributos-de-activo-de-los-dispositivos-de-red) junto a todos tus demás activos.

Un dispositivo solo con ping conserva el nombre y la dirección que le diste tú, o un escaneo de descubrimiento. Lo que su propio sondeo no ha leído, lo toma del descubrimiento:

- El nombre del sistema, la descripción, el `sysObjectID`, la ubicación, el contacto, el modelo, el número de serie, el firmware y la versión del software que leyó por SNMP el último [escaneo de descubrimiento](#descubrir-dispositivos-con-un-escaneo-de-red) de su dirección, y los nombres de DNS inverso y NetBIOS que encontró.
- Su dirección MAC, de la tabla ARP de un router recorrido de su sitio o, si no, del primer puerto Ethernet que leyó ese escaneo.
- Para un dispositivo sondeado por un nombre DNS, la dirección a la que su sonda resolvió ese nombre.

Estos datos se guardan junto a los campos propios del dispositivo, nunca dentro de ellos, y cada escaneo, recorrido de router o sondeo que vuelve a leer uno lo pone al día. Un escaneo lee la dirección MAC, el modelo, el número de serie, el firmware y la versión del software de un host con unas pocas solicitudes más tras su grupo de sistema, durante cinco segundos como máximo por host. Un host que deja de responderlas sigue contando como un host que respondió, y lo que el escaneo no pudo leer conserva su último valor. La vista general del dispositivo y su elemento del inventario indican qué escaneo, router o sonda leyó cada valor, y cuándo. Un valor que guardaste en el dispositivo nunca se sustituye. Cuando un escaneo encuentra otra máquina en la dirección del dispositivo, como una concesión DHCP que se movió, la vista general lo indica, y no se usa nada de lo que ese escaneo leyó allí. La columna **Fabricante / Modelo** de la lista **Dispositivos** muestra el fabricante que indican los datos del dispositivo, y el filtro **Proveedor** de la lista y el orden de la columna encuentran cada dispositivo por el fabricante que muestra la columna, ya se haya guardado en el dispositivo, lo haya leído su sondeo o un escaneo, o lo indiquen su controlador de red o la lista de dispositivos descubiertos.

Un switch, punto de acceso o appliance de Meraki no da por SNMP número de serie ni firmware: sondeado directamente, responde al grupo de sistema y a las tablas de interfaces, que dan su modelo y su dirección MAC, y nada más. Cuando una [conexión de Meraki](/docs/monitor/network-traffic#cisco-meraki-sin-netflow) lee su organización, el dispositivo toma esos datos, y todo lo demás que su sondeo deja vacío, del panel de Meraki, y su tarjeta **Inventario** nombra la conexión en una fila **Meraki**.

Para volver a leer un dispositivo ahora, pulsa **Actualizar** en su tarjeta **Inventario**. Su sonda lo consulta en menos de un minuto y su conexión de Meraki vuelve a leer la organización. La tarjeta indica cuándo ha llegado la nueva lectura, o que la sonda no pudo alcanzar el dispositivo. **Actualizar** está disponible para quien puede editar dispositivos de red, en un dispositivo que una sonda consulta o que una conexión de Meraki describe. Cuando llega la nueva lectura, el estado del dispositivo y su tarjeta **Detalles del dispositivo** también la muestran. Si tres minutos después solo el panel de Meraki sigue sin leerse, la tarjeta lo indica, con un enlace a la conexión de Meraki en la página **Tráfico** de la red, cuya fila dice por qué.

## Descubrir dispositivos con un escaneo de red

En lugar de añadir los dispositivos de uno en uno, recorre un rango de direcciones desde una sonda e importa lo que responda.

```mermaid title="De un escaneo a dispositivos sondeados"
flowchart TB
    Scan["Escaneo de descubrimiento<br/>en una sonda"]
    Ping["Hacer ping a cada<br/>dirección del rango"]
    Check{"¿Método de escaneo?"}
    Read["Leer el nombre y el fabricante<br/>de cada host por SNMP"]
    Found["Hosts encontrados"]
    Review["Revisar resultados:<br/>elegir e importar"]
    Rules["Reglas de importación automática:<br/>importan solas"]
    Devices["Dispositivos, sondeados<br/>por la sonda del escaneo"]
    Scan --> Ping
    Ping --> Check
    Check -->|"SNMP"| Read
    Check -->|"ICMP"| Found
    Read --> Found
    Found --> Review
    Found --> Rules
    Review --> Devices
    Rules --> Devices
```

:::steps
### Abrir el descubrimiento
Ve a **Red → Descubrimiento** y haz clic en **Iniciar escaneo**. **Descubrir dispositivos** en la **Vista general** de Red abre el mismo formulario.

### Decir qué escanear
Escribe el rango en **Objetivo del escaneo**, comprueba la **Sonda** y elige el **Método de escaneo**: **ICMP (ping)**, con el que empieza un escaneo nuevo, o **SNMP**.

### Añadir las credenciales que probar
Solo un escaneo SNMP pide credenciales: al elegir **SNMP** se añade el paso **Credenciales SNMP**, con los conjuntos de credenciales que probar. Un [escaneo ICMP](#escaneos-icmp) no tiene segundo paso, e **Iniciar escaneo** está en la primera página.

### Iniciar el escaneo
Haz clic en **Iniciar escaneo**. La sonda recorre el rango e informa de cuántos hosts escaneó y cuántos respondieron: cuántos respondieron a SNMP o, en un escaneo ICMP, cuántos respondieron al ping. Para recorrer el rango de nuevo más tarde, haz clic en **Ejecutar de nuevo** en el escaneo.

### Importar lo que encontró
Haz clic en **Revisar resultados** en el escaneo, elige los hosts que vas a importar y haz clic en **Siguiente**. Elige con qué frecuencia se comprueban y si cada uno recibe un monitor, y luego impórtalos; consulta [Importar lo que encontró un escaneo](#importar-lo-que-encontró-un-escaneo).
:::

| Campo | Descripción | Obligatorio |
| --- | --- | --- |
| Objetivo del escaneo | Las direcciones que escanear, en [notación CIDR o de rangos de octetos](#notación-del-objetivo-del-escaneo). | Sí |
| Sonda | La sonda que ejecuta el recorrido. Debe alcanzar el rango directamente. En OneUptime Cloud tiene que ser una sonda propia: las sondas de OneUptime en internet no ejecutan escaneos. Un proyecto con exactamente una sonda personalizada empieza con esa. Un proyecto sin sonda propia lo ve indicado, con **Añadir una sonda** junto al campo. | Sí |
| Método de escaneo | **ICMP (ping)** hace ping a cada dirección del rango y lista lo que responde, sin credenciales: un [escaneo ICMP](#escaneos-icmp). **SNMP** también hace ping y después pregunta a cada host que responde por su nombre y su fabricante. Un escaneo nuevo empieza con **ICMP (ping)**; **Editar** lo cambia después, y el escaneo vuelve a ejecutarse. | Sí |
| Credenciales que probar | El segundo paso de un escaneo SNMP: los conjuntos de credenciales que probar, en orden. A cada host se le pregunta con cada conjunto hasta que uno responde, así que añade un conjunto por grupo de dispositivos que compartan versión y comunidad o usuario v3. **Añadir más credenciales** añade uno. | Cuando el método es SNMP |

Plegados en **Más campos** del primer paso, para los escaneos que los necesitan:

| Campo | Descripción | Predeterminado |
| --- | --- | --- |
| Nombre | Para qué es el escaneo, para distinguirlo de los demás. La lista muestra el objetivo del escaneo cuando está vacío. | Vacío |
| Buscar nombres de Windows (NetBIOS) | Preguntar a cada host sin nombre de sistema SNMP por su nombre NetBIOS, su nombre de equipo Windows, por UDP 137. Ese nombre prevalece sobre el nombre DNS inverso del host. Solo direcciones privadas y sondas personalizadas; consulta [Cómo se nombran los dispositivos descubiertos](#cómo-se-nombran-los-dispositivos-descubiertos). | Activado |
| Nombrar los dispositivos por su nombre de host corto | Nombrar los dispositivos importados por la primera parte de un nombre de host totalmente calificado: `core-sw-01` en lugar de `core-sw-01.corp.example.com`. | Desactivado |
| Repetir este escaneo | Volver a ejecutar el escaneo cada cierto tiempo, el **Intervalo de nuevo escaneo (minutos)**, de al menos 15 minutos, para que el descubrimiento continúe; consulta [las reglas de importación automática](#importar-automáticamente-con-reglas-de-importación-automática). Los hosts que encuentra un escaneo repetido esperan tu revisión salvo que una regla de importación automática coincida con ellos. Desactivado, el escaneo muestra **Bajo demanda** y vuelve a ejecutarse cada vez que haces clic en **Ejecutar de nuevo**. | Desactivado |

### Notación del objetivo del escaneo

El objetivo del escaneo admite dos notaciones, ambas solo IPv4. CIDR es una subred contigua:

```text
192.168.1.0/24
10.0.5.0/28
```

Las direcciones de red y de difusión se omiten, así que un `/24` recorre 254 hosts. `/31` y `/32` no tienen dirección de red ni de difusión que omitir, así que se escanean todas sus direcciones.

En un rango de octetos, cualquiera de los cuatro octetos puede ser un rango inclusivo `low-high` en lugar de un solo número:

```text
10.16-22.0-255.51-66
10.48-50.0-255.51-66
192.168.1.10-40
10.0.0.5
```

Se escanea cada dirección del resultado, y ninguna se trata como dirección de red o de difusión, porque no hay longitud de prefijo de la que deducirla: `10.0.0.0-255` incluye `10.0.0.0` y `10.0.0.255`.

- Cada octeto es un número de 0 a 255, o un rango cuyo límite inferior va primero. `10.22-16.0.1` se rechaza como rango invertido en lugar de no escanear nada en silencio.
- Una dirección suelta (`10.0.0.5`) escanea exactamente ese host.
- Un escaneo cubre como máximo 32.768 direcciones. Un objetivo mayor se rechaza al guardar el escaneo: divídelo en varios escaneos o acota los rangos.

Los objetivos se comprueban al guardar el escaneo, así que una errata aparece en el formulario y no minutos después como un escaneo fallido.

Los rangos de octetos existen para redes que no tienen forma de bloques CIDR. `10.16-22.0-255.51-66` recorre de `.51` a `.66` en cada `/24` de `10.16` a `10.22`: 28.672 direcciones. Escrito en CIDR harían falta 1.792 escaneos, y el bloque CIDR más pequeño que lo contiene (`10.16.0.0/13`) tiene 512k direcciones, el 95% de las cuales no vale la pena sondear.

### Lo que importa un escaneo

Cada host que encuentra un escaneo se importa como dispositivo sondeado por sonda, con la sonda del escaneo asignada y el sondeo activado, así que tiene un estado desde su primer sondeo. Lo que cambia de un host a otro es lo que viene con él:

- Los hosts que respondieron a SNMP se importan con la dirección que respondió como nombre de host, el nombre elegido como se explica abajo y las credenciales que respondieron, así que un escaneo v3 importa dispositivos listos para recorrerse por v3 que empiezan a recopilar interfaces e inventario de inmediato.
- Los hosts que respondieron al ping pero no a SNMP — cada host que encuentra un [escaneo ICMP](#escaneos-icmp), y los hosts que un escaneo SNMP no pudo identificar — se importan sin credenciales. La sonda les hace ping según su horario; añade credenciales más tarde, en el dispositivo o como perfil en él o en su sitio, y la misma sonda empieza a recorrerlos también.

Un host ya registrado como dispositivo se marca como **Ya añadido** y nunca se importa dos veces. Un host se asocia al dispositivo que conoce la sonda del escaneo: uno que sondea, o si no, el único con esa dirección en un sitio donde sondea dispositivos o es la sonda predeterminada. Cada sucursal puede tener su propio `10.0.0.5`, así que el dispositivo de otro sitio con la misma dirección no hace que un host se marque como **Ya añadido**. Una sonda que no sondea nada y no es la sonda predeterminada de ningún sitio lo asocia al único dispositivo del proyecto con esa dirección. Cuando más de un dispositivo tiene esa dirección, la fila del host dice cuál es y por qué, o por qué la sonda no puede distinguirlos, con enlaces a los dispositivos. Cuando la sonda no puede saber cuál de dos dispositivos con esa dirección encontró, el host muestra **Ya añadido** y no se puede seleccionar: dale al dispositivo correcto su monitor desde su propia página. El sondeo da a cada dispositivo importado un estado; para enterarte cuando uno caiga, dale un monitor: elige **Un monitor por dispositivo** al importar, o deja que una [política de alertas](#políticas-de-alertas) le dé uno a cada dispositivo que cubre. Un host registrado que ya tiene un monitor muestra **Ya monitorizado** en su lugar, con un enlace a su monitor. Uno que no tiene monitor puede volver a seleccionarse para darle uno: la importación le da al dispositivo el monitor de la plantilla y no cambia nada más en él.

Cuando los hosts que importas incluyen hosts SNMP, el paso **Monitoreo** de la importación ofrece **Aplicar la plantilla del fabricante de cada host SNMP en su primer sondeo (recomendado)**, activado por defecto: cada dispositivo SNMP importado recibe la [plantilla del fabricante](#plantillas-de-salud-de-fabricantes) que corresponde a lo que informa su primer recorrido, sus OID de salud y sus tablas SNMP, igual que los dispositivos que trae una regla de importación automática. Un dispositivo cuyo fabricante no tiene plantilla queda como está. Desactiva el interruptor para un lote que deba empezar sin ella.

### Importar lo que encontró un escaneo

**Revisar resultados** abre los hosts del escaneo, los encontrados hasta ahora si sigue en curso, en un diálogo que los importa en tres pasos:

1. El paso **Elegir dispositivos** muestra cada host con el nombre que recibirá su dispositivo, su dirección y su fabricante; todos los hosts aún no añadidos empiezan seleccionados, y un host ya añadido sin monitor también puede seleccionarse, para darle uno: entonces muestra **Recibe un monitor**. Busca por nombre, nombre DNS, dirección o fabricante, o escribe una subred (`10.48.11.0/24`) o un rango de octetos (`10.48.11-12.0-255`) para listar los hosts que contiene. **Respuesta** (**SNMP** o **Sin SNMP**) y **Nombre** (**Con nombre** o **Solo dirección**) acotan más la lista. La casilla sobre la lista selecciona o deselecciona todos los hosts mostrados, en todas las páginas, y solo se importan los hosts seleccionados que la lista muestra.
2. El paso **Monitoreo** pregunta, con **Comprobar cada**, con qué frecuencia la sonda del escaneo comprueba los dispositivos, que pasa a ser el **Intervalo de sondeo (minutos)** de cada uno, y quién se entera cuando uno cae. **Solo estado** los importa con un estado y sin monitor. **Un monitor por dispositivo** da a cada uno un monitor a partir de la plantilla que elijas en **Plantilla de monitor**: el monitor de una plantilla de dispositivo de red lee los sondeos del dispositivo, el de una plantilla Ping, IP, Puerto o NTP comprueba la dirección propia del dispositivo desde la sonda del escaneo, según la programación de la plantilla, y el de una plantilla Sitio web, API o Certificado SSL comprueba la URL de la plantilla de la misma manera, con la dirección de cada dispositivo como host y el esquema, el puerto, la ruta y la cadena de consulta tal como están escritos. Las plantillas de otros tipos no pueden comprobar un dispositivo y no se muestran; **Gestionar plantillas** abre tus plantillas en una pestaña nueva, y una plantilla que añadas allí aparece en la lista cuando vuelvas. Antes de importar, el paso muestra qué genera cada comprobación de la plantilla: un incidente, una alerta o solo el estado del monitor. Las comprobaciones de una plantilla de dispositivo de red que leen un recorrido SNMP se muestran en **Solo dispositivos SNMP**, porque los hosts que solo respondieron al ping reciben ping, pero no se recorren, hasta que tengan credenciales SNMP; cuando todos los hosts solo respondieron al ping, esas comprobaciones se reúnen en una línea. La plantilla **Network device alert pack (recommended)** se ofrece primero, y un proyecto que aún no la tiene la recibe al importar. El resumen junto a las opciones dice lo que creará la importación, incluidos los dispositivos que tu plan ya no tiene espacio para monitorear, y cuenta aparte de los nuevos los dispositivos ya añadidos que reciben un monitor.
3. El paso **Importar** cuenta por separado dispositivos y monitores, a medida que cada uno se crea, ya existía o falla. Al terminar, enlaza a lo que creó y lista, bajo el motivo, cada host que no importó y cada dispositivo que importó sin su monitor. Un reintento vuelve a intentar solo los hosts que fallaron y nunca crea nada dos veces. **Detener importación** se detiene después del host que se está importando y conserva lo creado.

La importación se ejecuta en el servidor y actúa en tu nombre: cada dispositivo y cada monitor se crea con tus permisos, y lo que no puedes crear se lista con el motivo. Puedes cerrar el diálogo en cualquier momento: la fila del escaneo muestra cuánto ha avanzado la importación, y **Ver progreso** la vuelve a abrir. **Importar más dispositivos** empieza de nuevo con los hosts que quedan. Una importación admite hasta 5.000 hosts; importa un escaneo mayor por partes, por subred o según lo que respondieron los hosts. Las importaciones de un proyecto se ejecutan de una en una: la que se pide mientras otra está en curso espera a que termine.

### Ejecutar un escaneo de nuevo

Un escaneo no se agota con su primera ejecución. Para recorrer el mismo rango de nuevo, por ejemplo después de instalar dispositivos nuevos, haz clic en **Ejecutar de nuevo** en la fila del escaneo, debajo de cuándo se ejecutó por última vez. El mismo escaneo vuelve a ejecutarse con su propio objetivo, su sonda, su método de escaneo y sus credenciales, así que no se crea un segundo escaneo: su fila muestra **En cola**, luego **Escaneando**, y los resultados de la nueva ejecución sustituyen a los anteriores a medida que llegan. Los dispositivos que ya importaste quedan como están. Un escaneo que no se repite muestra **Bajo demanda** en la lista, y se ejecuta cada vez que haces clic en **Ejecutar de nuevo**.

**Ejecutar de nuevo** aparece en cuanto termina una ejecución, completada o fallida: mientras un escaneo está en cola o en curso, su progreso ocupa el lugar del botón, y se rechaza una segunda ejecución. También se rechaza una ejecución mientras la sonda del escaneo no está conectada a OneUptime, para que el escaneo conserve sus últimos resultados; inicia la sonda o elige otra sonda en **Editar**. Un escaneo que se repite conserva su programación: se repite con la misma frecuencia que antes, y su próxima ejecución se cuenta desde que termina esta. Ejecutar un escaneo requiere permiso para editar escaneos de descubrimiento; su fila indica quién lo ejecutó por última vez, y los registros de auditoría anotan cada ejecución como suya. Una clave de API con ese permiso también puede ejecutar un escaneo, con `POST /api/network-device-discovery-scan/<scan ID>/run`.

### Cómo se nombran los dispositivos descubiertos

Un host descubierto se nombra con el primero de estos nombres que tenga:

1. Su nombre de sistema SNMP (`sysName`), el nombre que el dispositivo informa de sí mismo. Un marcador como `localhost`, o una dirección IP, no cuenta.
2. Su nombre NetBIOS, el nombre de equipo que un host Windows o Samba informa de sí mismo, cuando el escaneo tiene **Buscar nombres de Windows (NetBIOS)** activado. Conserva las mayúsculas y minúsculas que informa el host: `WB0024KDS03`.
3. Su nombre DNS inverso, el registro PTR que la sonda busca después del recorrido.
4. Su dirección IP.

Los nombres propios del dispositivo van primero porque son los que usan sus responsables: un host Windows llamado `WB0024KDS03` conserva ese nombre aunque su zona inversa lo llame `wb-0024-kds03.wbhq.com`. El nombre DNS inverso tampoco se pierde: **Revisar resultados** lo muestra junto a la dirección, y el dispositivo lo conserva como su **Nombre DNS**. NetBIOS recorta un nombre de equipo a 15 caracteres, así que un nombre NetBIOS que es el comienzo de un nombre DNS inverso más largo (`WB-0024-KITCHEN` para `wb-0024-kitchen-display-03.wbhq.com`) cede ante el nombre DNS inverso.

**Revisar resultados** muestra el nombre que recibirá un dispositivo, y recibe el mismo nombre tanto si lo importas desde ahí como si lo hace una [regla de importación automática](#importar-automáticamente-con-reglas-de-importación-automática). El nombre de host del dispositivo es siempre su dirección IP. Mientras el nombre de un dispositivo siga siendo el que le dio el descubrimiento, su vista general muestra de dónde salió como **Origen del nombre**.

**Nombrar los dispositivos por su nombre de host corto** recorta un nombre totalmente calificado a su primera etiqueta: `core-sw-01.corp.example.com` se importa como `core-sw-01`. Se aplica a un nombre DNS inverso y a un `sysName` que sea un nombre de host totalmente calificado; todo lo demás (`Core Switch`, `ubuntu-22.04`, una dirección IP) queda como está. Solo cambia cómo se llaman los dispositivos, así que no hace falta volver a escanear: **Revisar resultados** y las reglas de importación automática lo usan la próxima vez que nombran un host, y los dispositivos ya importados conservan sus nombres.

Un dispositivo importado desde un host con nombre DNS inverso conserva el nombre completo como su **Nombre DNS**, use o no el escaneo nombres cortos. Se muestra en la vista general del dispositivo, la búsqueda de la lista **Dispositivos** lo encuentra, y las reglas de asignación de sitios comparan los patrones de nombre de host con él, así que una regla `*.store-0660.corp.example.com` sigue ubicando un dispositivo cuyo nombre perdió su dominio. Un nombre NetBIOS nunca se guarda como nombre DNS: el host lo informa de sí mismo, y no es un registro DNS.

> [!WARNING]
> Las reglas de etiquetas y de propietario comparan el nombre del dispositivo. Un patrón escrito para nombres DNS (`*.wbhq.com`) o nombres completos (`*.corp.example.com`) no coincide con un dispositivo nombrado por su propio nombre o por su nombre corto. Las reglas de asignación de sitios también prueban el nombre DNS, así que siguen coincidiendo.

Para acortar los dispositivos que ya importaste, selecciónalos en la lista **Dispositivos** y usa **Shorten Names to Hostname**. La confirmación muestra cuántos dispositivos se renombrarán, con ejemplos. Un dispositivo sin nombre DNS conserva su nombre completo como nombre DNS, salvo que ese nombre sea también su nombre de sistema SNMP o sea lo bastante largo como para haberse recortado al importarlo. Un dispositivo se omite cuando otro dispositivo ya tiene su nombre corto, cuando dos dispositivos seleccionados recibirían el mismo nombre corto, o cuando su nombre cambió después de que lo seleccionaras. Las reglas de asignación de sitios se vuelven a ejecutar para cada dispositivo renombrado; las de etiquetas y de propietario no, así que usa [Ejecutar ahora](/docs/configuration/run-rules-now) en una regla que compare nombres de dispositivos. Los monitores Ping existentes conservan sus nombres, y las series de métricas etiquetadas con el nombre del dispositivo empiezan una serie nueva con el nombre nuevo.

:::details Nombres NetBIOS: cómo funciona la búsqueda
Los hosts Windows y Samba a menudo no tienen agente SNMP, así que sin esto aparecerían con un nombre DNS inverso que sus responsables quizá no usan, o por su dirección. Con **Buscar nombres de Windows (NetBIOS)** activado, la sonda pregunta después del recorrido a cada host sin nombre de sistema SNMP por su nombre NetBIOS, con una consulta NBSTAT a UDP 137, empezando por los hosts sin nombre DNS inverso. La opción está activada en los escaneos nuevos y desactivada en los creados antes de que existiera; activarla o desactivarla conserva los resultados del escaneo y surte efecto la próxima vez que se ejecute. Funciona en la medida de lo posible:

- Solo se pregunta a los hosts con direcciones privadas (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) y de NAT de operador (`100.64.0.0/10`). Nunca a las direcciones públicas.
- Las sondas globales nunca envían las consultas, diga lo que diga el escaneo. Ejecuta el escaneo desde una [sonda personalizada](/docs/probe/custom-probe) dentro de la red, y permite UDP 137 desde la sonda y las respuestas de vuelta.
- El nombre conserva las mayúsculas y minúsculas que informa el host (`FILESRV01`), y solo se usa si tiene entre 1 y 15 caracteres, es una etiqueta de nombre de host válida y contiene una letra.
- La búsqueda pregunta como máximo a 2.000 hosts por escaneo y añade hasta un minuto aproximadamente al final del escaneo. Una sonda personalizada puede aumentar el número de hosts con `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS`. Cuando el límite o el tiempo la detienen antes de terminar, el mensaje de estado del escaneo dice a cuántos hosts no se preguntó, y un host que no responde conserva su nombre DNS inverso, o su dirección, como nombre.
- Las consultas NBSTAT a muchos hosts pueden disparar reglas de detección de intrusiones. Desactiva la opción en los escaneos de redes donde eso importe, o avisa antes a tu equipo de seguridad.
:::

:::details Cuando un host no tiene nombre
Un host que aparece por su dirección en **Revisar resultados** muestra **No se encontró ningún nombre** y un (i) al lado. Pasa el ratón por encima del (i) o dale el foco para ver qué devolvió cada forma de nombrarlo:

- SNMP: el escaneo no comprobó SNMP, el host no respondió, o respondió sin nombre de sistema o con uno que no sirve como nombre, como `localhost` o una dirección IP.
- NetBIOS: la opción está desactivada para el escaneo, el escaneo se ejecutó en una sonda global, no se preguntó por la dirección (una dirección pública, o se alcanzó el límite de hosts o de tiempo), o el host no respondió en UDP 137.
- DNS inverso: el servidor DNS de la sonda no tiene registro PTR para la dirección, devolvió uno que no es un nombre de host válido, no respondió a tiempo, falló (SERVFAIL), rechazó la consulta o no estaba accesible; o la dirección nunca se consultó, porque el escaneo se quedó sin tiempo para las búsquedas de nombres o el servidor DNS no respondía en absoluto.

La sonda busca los nombres a través de sus propios servidores DNS, los de `/etc/resolv.conf` donde se ejecuta: los del host en las sondas incluidas de Docker Compose, el DNS del clúster en una sonda en Kubernetes. Puede que no sean los servidores a los que pregunta tu equipo, así que cuando un host que sabes que tiene registro PTR no muestra ninguno, ejecuta `oneuptime lookup <address>` [dentro del contenedor o el pod de la sonda](/docs/probe/custom-probe#probar-desde-dentro-de-la-sonda) para ver qué responde cada uno de sus servidores DNS. Una búsqueda que agota el tiempo o falla se reintenta una vez mientras dure el tiempo del escaneo para las búsquedas de nombres, preguntando a cada servidor de nombres configurado por turno (hasta tres), y solo el «sin registro PTR» del primer servidor de nombres es definitivo. Cuando las búsquedas siguen fallando, el mensaje de estado del escaneo dice para cuántos hosts, y un nuevo escaneo vuelve a intentarlo. Los nombres de `/etc/hosts` de la sonda se usan antes de preguntar al DNS.
:::

:::details Mejores nombres encontrados más tarde
Un escaneo no siempre encuentra el mejor nombre de un host a la primera. Los resultados parciales que sube un escaneo en curso no llevan nombres, porque los nombres DNS inversos y NetBIOS se buscan una vez, después del recorrido, así que un host importado a partir de ellos — por una regla de importación automática, o desde **Revisar resultados** mientras el escaneo sigue en curso — se nombra al principio por su dirección IP. Una respuesta NetBIOS puede perderse, y un host puede tener un agente SNMP después de importarse.

Por eso un dispositivo que nombró el descubrimiento recuerda de dónde salió su nombre. Cuando un escaneo terminado de su dirección encuentra un nombre mejor — su nombre de sistema SNMP o su nombre NetBIOS en lugar de su nombre DNS inverso, cualquier nombre en lugar de su dirección IP —, el dispositivo se renombra con el nombre que le daría ahora una importación, y su nombre DNS se rellena si no tiene. Si otro dispositivo ya tiene ese nombre, el dispositivo se nombra con su dirección entre paréntesis (`FILESRV01 (10.0.0.5)`), y si también está ocupado, conserva su nombre. Un escaneo solo cambia el dispositivo que su sonda conoce en esa dirección, el mismo por el que un host se marca como **Ya añadido**: el dispositivo de otro sitio con la misma dirección conserva su nombre y sus datos, y cuando la sonda no puede saber cuál de varios dispositivos encontró, no cambia ninguno.

Un nombre solo mejora: un dispositivo conserva su nombre cuando cambia su registro DNS, o cuando un escaneo posterior no obtiene respuesta NetBIOS. Un dispositivo con nombre DNS solo se renombra con un escaneo que encuentra ese mismo nombre DNS en su dirección, así que cuando la dirección pertenece ahora a otra máquina (una concesión DHCP que se movió, por ejemplo) el dispositivo no toma el nombre de esa máquina. Un dispositivo que renombraste tú — en su página de Ajustes, mediante la API o con **Shorten Names to Hostname** — nunca lo renombra un escaneo, y lo mismo ocurre con un dispositivo nombrado por una [regla de nomenclatura](#nombrar-los-dispositivos-según-tu-convención-de-nomenclatura). Los dispositivos importados antes de que el descubrimiento registrara el origen de los nombres conservan sus nombres, salvo uno que un escaneo todavía en curso importó por su dirección IP, que se renombra cuando ese escaneo termina.
:::

### Nombrar los dispositivos según tu convención de nomenclatura

Cuando tus dispositivos siguen una convención de nomenclatura propia — `UN1216MNUPLR01` es el reproductor de menú del local 1216 —, déjala escrita como **reglas de nomenclatura** en **Red → Reglas → Reglas de nomenclatura**, y el descubrimiento nombra los dispositivos según ella en lugar de según lo que encuentra. Una regla dice a qué dispositivos se aplica (un rango de IP, el nombre descubierto, la dirección MAC, el fabricante y el sitio, con las mismas condiciones que cualquier regla de red) y cómo se llaman: un **patrón de nombre**, un texto con las partes que cambian de un dispositivo a otro entre llaves.

| Marcador | Se sustituye por | Ejemplo |
| --- | --- | --- |
| `{site.code}` | El **Código del sitio** del sitio al que pertenece el dispositivo (defínelo en los ajustes del sitio) | `1216` |
| `{site}` | El nombre del sitio del dispositivo | `Unit 1216` |
| `{discoveredName}` | El nombre que encontró el descubrimiento, como se describe más arriba | `dmb-5` |
| `{ip}`, `{ip.1}` … `{ip.4}` | La dirección IP, o una de sus cuatro partes | `51` |
| `{mac}` | La dirección MAC, 12 dígitos y letras | `00050BB07FFC` |
| `{vendor}` | El fabricante del dispositivo | `SICOM Systems` |
| `{lookup}` | El valor que la tabla de búsqueda de la regla da al dispositivo | `MNUPLR01` |
| `{n}`, `{nn}`, `{nnn}` | El número más bajo que hace único el nombre: `1`, `01`, `001` | `01` |

Un marcador puede ir seguido de filtros, uno tras otro: `upper`, `lower`, `first:N`, `last:N`, `digits` y `nospaces`. `{vendor|first:3|upper}` da `SIC`, y `{site|digits}` da `1216` para un sitio llamado «Unit 1216». El formulario de la regla ofrece cada marcador como un botón y, mientras escribes, muestra el nombre que recibiría un dispositivo de ejemplo.

Algunas convenciones son una tabla más que una fórmula: en la subred de cada local, el dispositivo en `.51` es el reproductor de menú `MNUPLR01`, y el de `.151`, la pantalla izquierda `MNUSCR01`. Abre la sección **Tabla de búsqueda** en el paso **Nombre** de la regla, elige cuál es su clave — la última parte de la dirección IP, la dirección IP, la dirección MAC o el nombre descubierto — y escribe las filas, pega dos columnas desde una hoja de cálculo o importa un archivo CSV (**Exportar CSV** la vuelve a guardar en un archivo). Luego `UN{site.code}{lookup}` nombra los paneles de menú de todos los locales con una sola regla.

Las reglas se prueban empezando por arriba de la lista, y las arrastras para cambiar su orden. La primera regla habilitada que coincide con un dispositivo, y tiene todos los valores que necesita su patrón, lo nombra. Un dispositivo que una regla no puede nombrar — su sitio no tiene código, su dirección no tiene fila en la tabla de búsqueda — queda para la siguiente regla. Los nombres de dispositivo son únicos en un proyecto, así que un patrón con un número toma el número más bajo que aún esté libre — `UN{site.code}DRTPLR{nn}` cuenta desde `01` en cada local — y si un patrón sin número da un nombre que ya tiene otro dispositivo, el dispositivo se queda con su nombre descubierto.

Las reglas nombran un dispositivo cuando se importa: desde **Revisar resultados**, desde **Dispositivos descubiertos** con **Añadir al monitoreo**, y mediante las reglas de importación automática. **Revisar resultados** muestra, bajo cada host, el nombre con el que se creará su dispositivo — **Se llamará** `UN1216DRTPLR02` — o por qué una regla no puede nombrarlo, y **Añadir al monitoreo** lista los nombres de la misma manera. Un dispositivo nombrado por una regla conserva el nombre que encontró el descubrimiento como su **Nombre descubierto**, y se crea en el sitio que le dan las reglas de asignación de sitios, así que su nombre y su sitio siempre concuerdan. Un escaneo posterior nunca lo renombra, aunque encuentre un nombre mejor. A un dispositivo que todavía tiene el nombre que le dio el descubrimiento, como uno importado con su dirección IP mientras su escaneo seguía en curso, lo nombran las reglas cuando un escaneo terminado encuentra un nombre mejor para él.

Para que los dispositivos que ya tienes sigan la convención, pulsa **Aplicar a los dispositivos existentes** en la página Reglas de nomenclatura, o selecciona dispositivos en la lista **Dispositivos** y usa **Aplicar reglas de nomenclatura**. Nada se renombra hasta que confirmes: la vista previa lista cada dispositivo cuyo nombre no sigue las reglas con el nombre que recibiría, los dispositivos que una regla aún no puede nombrar con el motivo, y cuenta los dispositivos que ya las siguen. Los dispositivos nombrados por el descubrimiento o por una regla aparecen marcados; los dispositivos cuyo nombre escribió alguien aparecen sin marcar, así que un nombre que eligió una persona solo se cambia si marcas el dispositivo. Un dispositivo que ya lleva un número de su patrón conserva ese número. Aplicar las reglas requiere permiso para editar las reglas de nomenclatura y para editar todos los dispositivos de red del proyecto.

### Importar automáticamente con reglas de importación automática

Revisar cada escaneo a mano no escala más allá de las primeras subredes. **Red → Reglas → Reglas de importación automática** es donde dejas escrita la importación una vez: una regla dice qué hosts descubiertos reclama (un rango de IP, y patrones opcionales de nombre de sistema, descripción y `sysObjectID`) y, opcionalmente, qué plantilla de monitor y qué [plantilla de recopilación de OID](#plantillas-de-recopilación-de-oid) reciben los dispositivos que importa. El monitor de una plantilla de dispositivo de red lee los sondeos de cada dispositivo, el de una plantilla Ping, IP, Puerto o NTP comprueba la dirección propia de cada dispositivo, y el de una plantilla Sitio web, API o Certificado SSL comprueba la URL de la plantilla con la dirección de cada dispositivo como host. Un dispositivo que el proyecto ya tiene también recibe el monitor de la plantilla, salvo que ya tenga uno: un monitor de la misma plantilla, o del mismo tipo que comprueba lo mismo, creado para él, asociado a él, vinculado a él o que lo vigila. Un monitor de otro tipo, o un monitor de dispositivo de red de otra plantilla o de ninguna, nunca lo impide, así que un dispositivo nunca recibe el mismo monitor dos veces, y nunca se queda sin el que da la regla. Un monitor que creó la regla sigue contando después de que alguien lo mueva a otra plantilla o lo desvincule, así que la regla nunca vuelve a crearlo. Una regla marcada como exclusión no reclama nada y veta a las demás: así se apartan impresoras y teléfonos de una regla de subred amplia.

Apuntar una regla a otra plantilla del mismo tipo ofrece mover primero allí los monitores de sus dispositivos, y esa es la opción recomendada. Los demás cambios de la regla se guardan al momento, los monitores se mueven en el servidor, cada uno conservando su nombre, su historial, sus etiquetas, sus propietarios y sus incidentes, y la regla usa la nueva plantilla cuando todos ellos están en ella, así que nunca da a un dispositivo un segundo monitor. La página muestra el progreso del movimiento, con **Detener** y **Reintentar**. **Guardar sin mover** apunta la regla a la nueva plantilla ahora y deja los monitores como están: cada dispositivo conserva su monitor y recibe el de la nueva plantilla a su lado.

En una regla, **Comprobar cada** fija con qué frecuencia la sonda del escaneo sondea cada dispositivo que importa la regla, igual que **Comprobar cada** al importar desde **Revisar resultados**; si se deja vacío, es cada 5 minutos. Una regla con **Incluir hosts solo con ping** activado también importa los hosts que solo respondieron al ping, entre ellos cada host que encuentra un [escaneo ICMP](#escaneos-icmp), y les da también su plantilla de monitor: la sonda les hace ping, así que las comprobaciones de la plantilla sobre si un dispositivo está activo y sobre los traps que envía funcionan para ellos de inmediato, y sus comprobaciones que leen un recorrido SNMP, en cuanto el dispositivo tiene credenciales.

Las reglas no tienen horario propio ni lo necesitan. Las reglas habilitadas se ejecutan solas sobre los resultados de cada escaneo a medida que llegan, incluidos los resultados parciales que sube un recorrido largo mientras sigue en curso, así que los hosts se importan un minuto después de encontrarse en lugar de al final del rango. Activa **Repetir este escaneo** en un escaneo de descubrimiento y la pareja se convierte en un acuerdo permanente: el escaneo vuelve a recorrer su rango con tu intervalo, y cada host nuevo que encuentra se importa sin que nadie pulse nada.

Guardar una regla también la aplica a los resultados que el proyecto ya tiene: una regla que escribes o habilitas hoy alcanza en aproximadamente un minuto los hosts descubiertos en las últimas 24 horas, así que una regla escrita después de un escaneo no se queda esperando a que el escaneo vuelva a ejecutarse. Los resultados más antiguos no se tocan, porque importar un parque descubierto el mes pasado es una decisión, no un efecto secundario de guardar una regla. Para importar lo que un rango contiene hoy, haz clic en **Ejecutar de nuevo** en su escaneo: los resultados nuevos son recientes, y las reglas los importan en el minuto siguiente a su llegada. Para importar los resultados antiguos tal como están, usa los dos botones de una regla, que alcanzan cada escaneo del proyecto, por antiguo que sea:

- **Simulación** evalúa cada escaneo terminado e informa de lo que la regla importaría y monitorearía. No se escribe nada, así que es la forma segura de ver qué reclamaría una regla antes de habilitarla sobre un parque en producción. Una regla deshabilitada puede simularse; solo una ejecución real exige que esté habilitada, por eso una regla creada en el panel empieza con **Habilitado** desactivado: simúlala y después actívala.
- **Ejecutar regla** hace la misma evaluación y realiza la importación.

**Quién puede ejecutar una regla.** Una ejecución alcanza cada escaneo del proyecto, así que pulsar **Simulación** o **Ejecutar regla** requiere permisos que alcancen todo el proyecto: permiso para editar la regla, para crear dispositivos de red y - cuando la regla tiene una plantilla de monitor - para crear monitores, cada uno con alcance a todos los recursos del proyecto. Un permiso limitado a etiquetas o a dispositivos propios no basta, y un bloqueo de equipo con etiquetas sobre la creación de dispositivos o monitores rechaza la ejecución. **Ejecutar ahora** de una regla de asignación de sitios o de etiquetas de dispositivos requiere permiso para editar la regla y para editar dispositivos de red, con alcance a todo el proyecto de la misma manera (consulta [Ejecutar reglas sobre recursos existentes](/docs/configuration/run-rules-now#antes-de-empezar), que nombra cada permiso).

Los parques grandes se importan en lotes a ritmo controlado. Crear un dispositivo o un monitor pasa por todo el procesamiento — asignación de sitio, propietarios, etiquetas y, en los monitores, el plan, el estado y las páginas de estado —, así que una ejecución crea unos cientos de cada a la vez en lugar de decenas de miles de golpe. Una pulsación de **Ejecutar regla** encadena tantos lotes como necesite el parque e informa del total, así que un escaneo de 900 routers es una sola pulsación. Si una ejecución se detiene con trabajo pendiente, el informe dice exactamente cuánto («Stopped at the run cap with 409 active monitors still to create»), y volver a pulsar el botón continúa: los hosts ya importados y los monitores ya creados se omiten, así que volver a ejecutar nunca añade dos veces.

Los dispositivos y los monitores son trabajos separados con límites separados: una regla que recibe una plantilla de monitor después de importar sus dispositivos no crea ningún dispositivo, solo monitores, y su informe lo dice.

### Escaneos ICMP

Con **ICMP (ping)** como **Método de escaneo**, con el que empieza un escaneo nuevo, el escaneo es un simple recorrido ICMP: hace ping a cada dirección del rango, informa de las que respondieron y no envía ningún paquete SNMP. El formulario no tiene paso de Credenciales SNMP, así que queda en una sola página con **Iniciar escaneo**, y no se pide ni se guarda en el escaneo ninguna versión, cadena de comunidad ni credencial v3.

Puedes cambiar el método más tarde, con **Editar** en el escaneo. Un método cambiado vuelve a ejecutar el escaneo: se borran los hosts que encontró su última ejecución, y los dispositivos que ya importaste se quedan como están.

Recurre a uno cuando:

- No tienes credenciales SNMP para el rango: un laboratorio, una red de un inquilino, una subred que heredaste. Un escaneo ICMP te dice qué está vivo ahí sin que tengas que adivinar antes una cadena de comunidad.
- Quieres un inventario más que una comprobación de identidad: qué responde en este rango, no qué modelo es. También es el más rápido de los dos, porque se salta la consulta SNMP y su tiempo de espera por host en los hosts que responden al ping pero no te hablarán por SNMP.

Dos cosas que conviene saber antes de ejecutar uno:

- La sonda necesita un entorno de ejecución que permita ICMP. El recorrido hace ping con `fping`, un solo proceso para miles de direcciones, y da a cada dirección los dos ecos separados por un segundo que le daría `ping`. Cuando `fping` falta o falla, ejecuta en su lugar el `ping` del sistema operativo una vez por dirección, lo que le cuesta a la sonda más CPU. Los dos necesitan la capacidad `NET_RAW` o un `net.ipv4.ping_group_range` que incluya al usuario de la sonda (`fping` desde la versión 5.2). Los despliegues de OneUptime tienen una cosa o la otra: `docker-compose.base.yml` añade la capacidad, el chart de Helm define el rango y la imagen de la sonda tiene los dos programas. Un fallo aquí suele significar que un `securityContext` de Kubernetes endurecido impide que la sonda haga ping, o que una imagen de sonda personalizada omitió tanto `fping` como `ping`. Un escaneo ICMP no tiene entonces nada más que probar, así que falla con un mensaje que lo dice, en lugar de informar de un rango vacío. Si el ping deja de funcionar a mitad, el escaneo conserva los hosts que ya confirmó e indica que el rango no se comprobó entero.
- Todo lo que encuentra se importa como dispositivo sondeado por sonda sin credenciales, al que la sonda del escaneo hace ping desde su primer sondeo. Añade credenciales, en el dispositivo o como perfil en él o en su sitio, cuando las tengas, y la sonda empieza también a recorrer el dispositivo.

Un escaneo ICMP solo encuentra hosts que responden al eco ICMP. Los hosts que descartan el ping (los hosts Windows por defecto, y a menudo las VLAN de gestión) le resultan invisibles aunque respondan a SNMP. Un escaneo SNMP cubre ese caso: cuando su pasada de ping no encuentra ningún equipo que responda a SNMP, vuelve atrás y pregunta también por SNMP a las direcciones silenciosas. Así que, si esperas dispositivos gestionados en un rango y un escaneo ICMP vuelve vacío, cambia su **Método de escaneo** a **SNMP**.

## Alertas

El sondeo te da estado, inventario y gráficos. Los incidentes, las alertas y los avisos de guardia necesitan un monitor, y hay dos formas de tener uno: una política de alertas que mantiene un monitor en cada dispositivo de un conjunto, o un monitor que creas para un dispositivo.

### Políticas de alertas

**Red → Ajustes → Políticas de alertas** es donde las alertas de una flota quedan escritas una vez. Una política dice qué dispositivos (un alcance de sitios, roles de dispositivo y etiquetas) y sobre qué se alerta (una plantilla de monitor de dispositivo de red), de modo que «cada switch de almacén genera un incidente cuando deja de ser accesible» es una fila y no doscientos monitores.

```mermaid title="Lo que mantiene una política de alertas"
flowchart TB
    Scope["Alcance: sitios, roles<br/>y etiquetas"]
    Template["Plantilla de monitor<br/>de dispositivo de red"]
    Match["Cada dispositivo sondeado por<br/>sonda que encaja en el alcance"]
    Monitors["Un monitor por dispositivo,<br/>con su nombre"]
    Alerts["Incidentes y alertas"]
    Scope --> Match
    Match --> Monitors
    Template --> Monitors
    Monitors -->|"Criterio cumplido"| Alerts
```

OneUptime mantiene entonces un monitor de dispositivo de red por cada dispositivo que coincide, creado a partir de la plantilla, a medida que los dispositivos se añaden, se mueven entre sitios, se reetiquetan, se archivan y se eliminan; el switch número doscientos uno queda cubierto en cuanto se descubre. Un cambio en unos pocos dispositivos se aplica al momento, y un barrido cada cinco minutos recoge los cambios más grandes, como mover mil dispositivos a un sitio.

- **Alcance**: Y entre tipos y O dentro de un tipo: un dispositivo debe coincidir con los sitios y los roles y las etiquetas, donde «en el sitio A o en el sitio B» se cumple con cualquiera de los dos. Un tipo vacío coincide con todo, así que una política con todos los tipos vacíos cubre cada dispositivo del proyecto, y la tabla muestra **Todos los dispositivos** a su lado.
- Solo se cubren los dispositivos sondeados por sonda que tienen una sonda. Un dispositivo con la anulación con monitor vinculado ya tiene su propio monitor, y un dispositivo archivado se deja aparte.
- Los monitores aprovisionados llevan el nombre del dispositivo y se mantienen al día con la plantilla: edita los criterios de la plantilla y cada monitor los sigue; edita a mano un monitor aprovisionado y la siguiente sincronización lo sobrescribe. Deshabilitar una política pone en pausa sus monitores sin eliminarlos; eliminar una política elimina los monitores que aprovisionó.
- Lo que alguien activa o desactiva a mano se queda así. Un monitor aprovisionado que alguien desactivó sigue desactivado hasta que alguien lo active, cambie lo que cambie en la política o en el dispositivo: volver a habilitar una política deshabilitada activa solo los monitores que se desactivaron al deshabilitarla. Uno que alguien activa mientras la política está deshabilitada sigue funcionando.
- Un monitor aprovisionado que alguien mueve a otra plantilla, o desvincula de la plantilla de la política, es de esa persona a partir de entonces: la política lo deja ir, nunca lo sustituye ni lo elimina, y no da a su dispositivo ningún otro monitor. Consulta [Plantillas de monitor](/docs/monitor/monitor-templates).
- Apuntar una política a otra plantilla mueve allí sus monitores en lugar de sustituirlos. Antes de guardar, el formulario indica cuántos monitores se mueven: cada uno toma los criterios, el intervalo y el acuerdo de sondas de la nueva plantilla, conserva su nombre, su historial, sus etiquetas, sus propietarios y sus incidentes, y sigue siendo de la política. El movimiento se ejecuta en el servidor, con su progreso en la página, y un monitor que alguien movió o desvinculó mientras tanto se queda como esa persona lo dejó.
- Una plantilla solo puede respaldar una política, y no puede elegirla a la vez una regla de importación automática, porque un monitor aprovisionado pertenece a un dispositivo y a una plantilla. El formulario rechaza esas elecciones con una frase. Una política sobrevive a su plantilla: conserva su nombre y su alcance, no aprovisiona nada hasta que se elige otra plantilla, y aparece en la tabla sin plantilla.

> [!IMPORTANT]
> Cada monitor que aprovisiona una política cuenta para tu plan. Una política sobre un parque grande son muchos monitores con un solo guardado, así que la confirmación de la política recomendada indica el número de dispositivos del proyecto antes de crear nada.

La columna **Dispositivos cubiertos** de la tabla muestra **Aún no contabilizado** hasta la primera sincronización de la política, y **Última sincronización** dice cuándo fue, o por qué falló.

Mientras no hay políticas, la página ofrece **Crear la política recomendada**: una plantilla de monitor **Network device alert pack (recommended)**, que lleva el [paquete de alertas recomendado](#paquete-de-alertas-recomendado), y una política **Alert on every device** que la aplica a todo el proyecto. La plantilla se vuelve a encontrar por una marca en su descripción, así que la acción nunca crea una segunda copia, y es una plantilla de monitor que también puedes usar para los monitores que creas tú. Acota después el alcance de la política si todo el proyecto es demasiado.

### Un dispositivo cada vez

Abre la página del dispositivo y haz clic en **Crear monitor** en la tarjeta **Monitores que alertan sobre este dispositivo**. El formulario del monitor se abre con el tipo Dispositivo de red y el dispositivo elegidos, y el [paquete de alertas recomendado](#paquete-de-alertas-recomendado) relleno: revísalo, define las gravedades y las políticas de guardia, y guarda.

La mayoría de los switches, routers, firewalls e impresoras también sirven una interfaz web en su propia dirección. **Monitorear la interfaz web**, en la misma tarjeta, abre un monitor de **Sitio web** para ella: `https://` en la dirección del dispositivo, con **Permitir certificados autofirmados** activado, ya que la interfaz web de un dispositivo casi siempre usa uno, comprobado desde la propia sonda del dispositivo y con el nombre del dispositivo. Cambia la URL si la interfaz responde por `http`, en otro puerto o bajo una ruta, y guarda. La tarjeta muestra el monitor mientras su nombre contenga el nombre del dispositivo y su URL esté en la dirección del dispositivo; no cambia el estado del dispositivo.

Para crear uno desde **Monitores**:

1. Ve a **Monitores** y haz clic en **Crear monitor**.
2. Elige **Dispositivo de red** como tipo de monitor.
3. Elige el dispositivo de red sobre el que alertar. Todo lo relativo a recopilar datos — nombre de host, credenciales, horario, recorridos de interfaces, OID de salud — viene del dispositivo; el monitor solo elige sobre qué alertar, mediante sus criterios.

Un monitor de dispositivo de red no tiene intervalo propio: se evalúa cada vez que llegan los resultados de sondeo del dispositivo, y cada vez que llega un trap del dispositivo.

Cuando los sondeos se detienen, el monitor se sigue evaluando. Cuando un dispositivo lleva tres intervalos de sondeo, y al menos diez minutos, sin un sondeo, sus monitores se evalúan una vez, cada vez que se detienen los sondeos, como un sondeo que no pudo alcanzarlo (una comprobación se ejecuta cada cinco minutos): se dispara un criterio que coincide con **Dispositivo SNMP en línea** o **Dispositivo accesible (ICMP)** en False, como **Device unreachable**, y el incidente dice por qué no llegó ningún sondeo, por ejemplo que la sonda está caída o que el dispositivo no tiene sonda. Un dispositivo con el sondeo desactivado, o con la [anulación con monitor vinculado](#la-anulación-con-monitor-vinculado), se deja tal cual. El siguiente sondeo evalúa el monitor como siempre. Sin embargo, una sonda con retraso no es un dispositivo caído: sondea primero los dispositivos que más tiempo llevan esperando y el resto espera su turno, así que, mientras la sonda de un dispositivo está conectada y con retraso, el dispositivo puede pasar sin sondeo tanto tiempo más como retraso lleve la sonda, más cinco minutos. Si su sonda lleva 20 minutos de retraso, un dispositivo que se sondea cada 5 minutos tiene 40 minutos. Hasta entonces, sus monitores conservan el estado de su último sondeo y no avisan a nadie, y el sondeo que llega al dispositivo los evalúa, de modo que un dispositivo caído abre su incidente en ese momento. Un dispositivo que pasa sin sondeo más tiempo del que explica el retraso de su sonda se evalúa como inaccesible, y el incidente dice que el retraso no explica la espera. La primera vez que una sonda retiene los monitores de sus dispositivos mientras va con retraso, se avisa una vez a sus propietarios, o a los Propietarios del proyecto si no tiene ninguno, como cuando se desconecta, con cuánto retraso lleva y cuántos de sus dispositivos esperan. Para avisar a alguien cada vez que una sonda se retrase, use un monitor de estado de sondas. Una sonda desconectada no va con retraso: sus dispositivos se evalúan como inaccesibles tras tres intervalos de sondeo, como se indica arriba.

Un monitor que creas para un dispositivo queda asociado a él: el que creas desde la tarjeta, y el que creas desde **Monitores** para la dirección de un dispositivo que conocen sus sondas, encontrado como los hosts de un escaneo: un dispositivo que sondean, o si no, el único con esa dirección en un sitio donde sondean dispositivos o son la sonda predeterminada. Las sondas que no sondean nada y no son la sonda predeterminada de ningún sitio solo lo asocian a un dispositivo sin sitio que sea el único del proyecto con esa dirección, así que un monitor nunca se asocia por suposición al dispositivo de otro sitio. En cualquier otro caso, elige el dispositivo en **Dispositivo de red**, en la sección **Más campos** del formulario, o cámbialo después en la tarjeta **Detalles** del monitor. **Añadir monitor existente**, en la tarjeta del dispositivo, asocia uno que creaste antes. Un monitor asociado aparece en las páginas del dispositivo, lo que genera se vincula al dispositivo, y una importación o una regla de importación automática lo cuenta, así que el dispositivo nunca recibe un segundo monitor igual. **Eliminar**, en la fila de un monitor asociado, lo desasocia cuando confirmas: deja de aparecer en el dispositivo, lo que genere a partir de entonces no se vincula al dispositivo, y las importaciones y las reglas de importación automática dejan de contarlo. El monitor en sí sigue comprobando, sin cambios. Un monitor que el dispositivo muestra por otro motivo, como uno que una importación creó para él o el monitor al que está vinculado, no tiene **Eliminar**. Cuando cambian las sondas de un monitor, OneUptime vuelve a calcular su asociación de la misma manera. Un monitor sin dispositivo asociado se asocia al dispositivo que sus sondas ven ahora. Una asociación que hizo OneUptime pasa a ese dispositivo, o se quita cuando no ven ninguno o no pueden distinguir dos. Una asociación que hiciste o quitaste se queda como la dejaste, y también una hecha antes de que OneUptime empezara a registrar quién la hizo. Cada cambio queda anotado en el feed del monitor. Debajo de los monitores del dispositivo, su tarjeta lista los monitores que comprueban su dirección pero no están asociados a ningún dispositivo. **Añadir** asocia uno cuyas sondas ven este dispositivo. Uno cuyas sondas no pueden distinguirlo de otro dispositivo con esa dirección, o que no sondean ningún dispositivo y no son la sonda predeterminada de ningún sitio, dice por qué y nombra los demás dispositivos: si comprueba este dispositivo, asócialo con **Añadir monitor existente**.

### Los incidentes y alertas de un dispositivo

Un incidente o una alerta puede tratar de un dispositivo de red. Elige el dispositivo en **Otros recursos afectados** al declarar un incidente o crear una alerta, o deja que lo vincule un monitor: lo que genera un monitor se vincula al dispositivo del que informa — el dispositivo que vigila un monitor de dispositivo de red, el dispositivo vinculado al monitor, el dispositivo para el que una importación de descubrimiento creó el monitor, y el dispositivo al que está asociado un monitor que creaste.

Las páginas **Incidentes** y **Alertas** del dispositivo, en **Actividad** dentro de su menú, muestran lo que está vinculado a él, y el menú y la vista general del dispositivo cuentan los abiertos. **Declarar incidente** y **Crear alerta** en esas páginas empiezan con el dispositivo ya elegido.

### Valores predeterminados de campos personalizados

Si tu proyecto define campos personalizados de monitor — fabricante, elemento de configuración, servicio responsable, lo que necesite tu CMDB —, una plantilla de monitor puede rellenarlos. Abre la plantilla desde **Monitores → Ajustes → Plantillas** y define sus **Valores predeterminados de campos personalizados**.

Cada monitor creado después a partir de esa plantilla lleva esos valores: los que creas con **Crear monitor desde plantilla**, y los que crea una regla de importación automática o una política de alertas cuando un [escaneo de descubrimiento](#descubrir-dispositivos-con-un-escaneo-de-red) trae mil dispositivos de golpe.

- Un campo que la plantilla deja vacío no es un valor predeterminado: cada monitor lo sigue respondiendo por su cuenta, así que una plantilla puede fijar el fabricante en toda una flota de switches mientras el elemento de configuración sigue siendo propio de cada dispositivo.
- Los valores predeterminados se aplican al crear un monitor, no a los monitores que ya existen. **Sincronizar campos personalizados con los monitores vinculados**, en la misma tarjeta, los lleva a los monitores existentes. Sobrescribe los campos que la plantilla fija, incluidos los valores escritos a mano, y su confirmación nombra antes esos campos; los campos que la plantilla deja vacíos nunca se tocan.

Un simple **Sincronizar desde la plantilla** deja en paz los campos personalizados: llevar los criterios o un intervalo nunca reescribe los valores de tus monitores.

## Criterios de monitoreo

Los criterios revisan cada resultado de sondeo y cada trap, y abren incidentes o alertas.

### Tipos de filtro disponibles

| Tipo de filtro | Qué comprueba | En un sondeo solo con ping |
| --- | --- | --- |
| SNMP Device Is Online | Si el dispositivo es accesible, por ping o SNMP: el mismo veredicto que su estado. A pesar de su nombre, un dispositivo que responde al ping está en línea aunque su SNMP falle. | Se evalúa |
| Device Is Reachable (ICMP) | Si el dispositivo respondió al ping de su sonda en este sondeo, hiciera lo que hiciera SNMP. | Se evalúa |
| ICMP Response Time (in ms) | El tiempo medio de ida y vuelta del ping del sondeo. Sin veredicto en un sondeo cuyo ping no recibió ningún eco. | Se evalúa |
| ICMP Packet Loss (in %) | La proporción de ecos del ping que el dispositivo no respondió. | Se evalúa |
| SNMP Walk Is Succeeding | Si el último recorrido SNMP fue correcto. Falso es el estado «SNMP fallando»: accesible, pero las interfaces y el inventario dejaron de actualizarse. | No se evalúa |
| SNMP Response Time (in ms) | El tiempo de respuesta del recorrido en milisegundos, nunca el del ping. | No se evalúa |
| SNMP OID Value | El valor que devolvió un OID. | No se evalúa |
| SNMP OID Exists | Si un OID devuelve un valor. | No se evalúa |
| SNMP OID Rate (per second) | Lo rápido que ha crecido un OID contador, por segundo, desde el sondeo anterior: un contador solo crece, así que alerta sobre esto y no sobre su valor. Sin veredicto hasta que se ha leído dos veces. | No se evalúa |
| SNMP Interface Is Down | Verdadero cuando una interfaz habilitada administrativamente está caída operativamente, o cuando el dispositivo ya no muestra la interfaz que nombra el criterio. | No se evalúa |
| SNMP Interface Utilization (in %) | El uso del enlace de la interfaz más cargada. | No se evalúa |
| SNMP Interface Errors (per second) | La tasa de errores de la peor interfaz. | No se evalúa |
| SNMP Fibre Channel Counter (per second) | Un contador Fibre Channel de los puertos de un switch SAN — errores de CRC, tramas descartadas, pérdida de crédito y el resto — por segundo, en el peor puerto del alcance; `*` lanza una alerta por puerto. | No se evalúa |
| SNMP Transceiver Not Detected | Verdadero cuando un puerto que tenía un óptico no ha informado ninguno durante dos sondeos seguidos, mientras el puerto está habilitado. | No se evalúa |
| SNMP Transceiver Past Alarm Threshold | Verdadero cuando una lectura de un óptico alcanza o supera un umbral de alarma que informa el dispositivo, o el dispositivo señala una pérdida de señal o un fallo del transmisor. | No se evalúa |
| SNMP Transceiver Past Warning Threshold | Lo mismo con los umbrales de advertencia; un óptico que supera un umbral de alarma también cuenta. | No se evalúa |
| SNMP Transceiver RX Power Drop (in dB) | Cuánto está la potencia recibida de un óptico por debajo de su mejor media diaria de los últimos 30 días. | No se evalúa |
| SNMP Transceiver Reading | Una lectura — potencia RX o TX (dBm), temperatura (°C), tensión de alimentación (V) o corriente de polarización (mA) — frente a un valor tuyo, para los dispositivos que no informan umbrales. Se cumple cuando coincide cualquier carril de cualquier óptico del alcance. | No se evalúa |
| SNMP Table Value | Una columna de una [tabla SNMP](#tablas-snmp), fila a fila. Se cumple cuando coincide cualquier fila del alcance; Row `*` genera una alerta por fila. | No se evalúa |
| SNMP Table Row Is Unhealthy | Verdadero cuando una fila del alcance tiene un estado fuera de los valores sanos de su columna. Row `*` genera una alerta por fila. | No se evalúa |
| SNMP Table Row Count | Cuántas filas tiene una tabla, o las filas del alcance. | No se evalúa |
| SNMP Trap Received (Trap OID) | Se cumple cuando llega del dispositivo un trap con el OID indicado. | Lo disparan los traps |
| SNMP Trap Varbind Value | Los valores que lleva un trap, o una de sus varbinds. | Lo disparan los traps |

En un sondeo sin recorrido, los criterios marcados «No se evalúa» no devuelven veredicto en lugar de uno fallido. Un criterio que abre un incidente cuando el tiempo de respuesta SNMP es demasiado alto no puede dispararse en un dispositivo que solo recibe ping, así que un dispositivo solo con ping vigilado por criterios basados en el recorrido nunca genera falsas alarmas. Un sondeo que no pudo leer las interfaces o una tabla del dispositivo, o que no obtuvo respuesta por SNMP, tampoco da veredicto sobre ellas: un incidente abierto por una de ellas sigue abierto hasta que un sondeo la vuelve a leer.

Las comprobaciones ICMP leen el ping que cada sondeo ya envía desde la sonda del dispositivo, junto a su recorrido SNMP, así que no necesitan ningún monitor de ping ni actualizar la sonda. Se pueden juzgar sobre un periodo, como las comprobaciones del tiempo de respuesta. Un sondeo de una sonda demasiado antigua para hacer ping no da ningún veredicto sobre ellas.

Las comprobaciones de interfaces necesitan **Recorrer interfaces** activado en los ajustes de sondeo del dispositivo, como lo está por defecto. Las comprobaciones de OID leen los OID de salud configurados del dispositivo. Las interfaces deshabilitadas administrativamente están caídas a propósito y nunca cuentan como fallos.

**Utilización de la interfaz SNMP (en %)** también admite **Anómalamente alto**, **Anómalamente bajo** y **Anómalo**, con **Sensibilidad** y **Ventana de referencia** como en un [Monitor de métricas](/docs/monitor/metrics-monitor). Cada interfaz en el alcance se compara con su propia utilización a la misma hora de la semana en días anteriores, tal como la sondeó este paso del monitor, así que un enlace de respaldo que va al máximo cada noche se juzga por sus propias noches, no por los puertos tranquilos de al lado. El incidente o la alerta nombra la interfaz que más se sale de su rango, y cuántas más se salen del suyo. Una interfaz sigue aprendiendo, y no genera nada, hasta que esa hora de la semana tiene dos semanas de su historial.

La utilización sondeada antes de que cada paso tuviera su propio historial no pertenece a ningún paso. Un monitor con un solo paso la lee como suya, así que no vuelve a aprender; un monitor con varios pasos la deja fuera, y cada paso aprende de sus propios sondeos. El historial de una interfaz llega tan atrás como se conservan las métricas de monitores: 30 días, salvo que una instalación autoalojada lo cambie. Si se conservan menos de dos semanas, un monitor con un solo paso compara cada interfaz con el rango de todas sus interfaces juntas, y un monitor con varios pasos sigue aprendiendo.

Los criterios de tablas SNMP eligen una tabla, una columna (para SNMP Table Value) y un alcance de filas. Vacío juzga todas las filas como una sola alerta combinada; `*` genera una alerta aparte por cada fila, que se resuelve sola y lleva el nombre de su fila; cualquier otra cosa nombra una fila por su nombre o su índice. Los números se comparan como números, y el texto tanto con el valor bruto como con su etiqueta, así que Distinto de `active` y Distinto de `1` detectan los dos un túnel de Sophos caído. Una tabla cuyo recorrido falló en este sondeo no se evalúa en lugar de leerse como vacía, y los criterios de tablas solo juzgan el recorrido actual, no un periodo de tiempo.

Los criterios de transceptores tienen alcance como las comprobaciones de interfaces: vacío juzga todos los ópticos como una sola alerta combinada, `*` genera una alerta aparte por cada puerto con un óptico (que se resuelve sola y lleva el nombre de su puerto), y cualquier otra cosa nombra un puerto por su nombre o su alias. Juzgan los [transceptores](#transceptores) del dispositivo tal como están en este sondeo, que ya llevan su historial — cuántos sondeos lleva un óptico ausente, un mes de potencia recibida —, así que tampoco se evalúan sobre un periodo. Un sondeo cuya lectura de transceptores falló los deja juzgando la última lectura buena, así que una alerta abierta no se resuelve en un sondeo que no pudo mirar.

### Los criterios de un monitor nuevo

Un monitor de dispositivo de red nuevo empieza con tres criterios. Se comprueban en orden, y el primero que coincide fija el estado del monitor:

| Criterio | Coincide cuando | Estado | Genera |
| --- | --- | --- | --- |
| Sin conexión | El dispositivo no responde ni al ping ni a SNMP: **Dispositivo SNMP en línea** está en Falso. | Sin conexión | Un incidente |
| SNMP falla | El dispositivo responde al ping, **Dispositivo accesible (ICMP)** está en Verdadero, mientras su recorrido falla, **Recorrido SNMP correcto** está en Falso. | En línea | Una alerta, con la gravedad de advertencia del proyecto |
| En línea | El dispositivo responde al ping o a SNMP. | En línea | Nada |

Que SNMP falle no significa estar sin conexión. Una cadena de comunidad cambiada, un agente SNMP detenido o una ACL detiene el recorrido en cada dispositivo al que afecta, mientras cada uno de ellos sigue respondiendo al ping y reenviando tráfico. Un problema de credenciales en 3.000 switches se traduce en 3.000 alertas que dicen que SNMP falla, con una sola cosa que arreglar, en lugar de 3.000 dispositivos caídos en tus páginas de estado. La alerta se resuelve en el primer sondeo cuyo recorrido funciona.

El criterio «SNMP falla» fija él mismo el estado en En línea, así que un dispositivo que estuvo sin conexión durante un sondeo y volvió con SNMP todavía fallando está En línea en ese sondeo, con la alerta.

Sin conexión exige que fallen los dos, no solo el ping, porque un equipo detrás de una ACL que descarta el ICMP de la sonda sigue respondiendo a SNMP, y está activo. Si todos los dispositivos que vigilas responden al ping, puedes usar en su lugar **Dispositivo accesible (ICMP)** en Falso como tu criterio Sin conexión, y añadir criterios de **Tiempo de respuesta ICMP (en ms)** o **Pérdida de paquetes ICMP (en %)** para un enlace lento o con pérdidas. A un dispositivo que solo recibe ping nunca se le dice que su SNMP falla: sin recorrido, ese criterio no se evalúa.

Los monitores creados antes de esto conservan sus criterios. Para dar a uno los nuevos criterios, añádelos en el formulario de criterios del monitor, o en la plantilla a partir de la que se crean los monitores y usa **Sincronizar desde la plantilla**.

### Paquete de alertas recomendado

Haz clic en **Añadir alertas recomendadas** en el formulario de criterios para añadir un conjunto de criterios predefinido: las alertas que quieren la mayoría de los operadores de red, sin construirlas a mano cada vez. El paquete viene relleno cuando creas un monitor desde la página del dispositivo, y es lo que lleva la plantilla de la política de alertas recomendada.

| Criterio | Se dispara cuando | Crea |
| --- | --- | --- |
| Device unreachable | El dispositivo deja de responder al ping y a SNMP. | Incidente |
| SNMP walk failing | El dispositivo responde al ping pero su recorrido SNMP falla. Mantiene el monitor en línea. | Alerta |
| Interface down | Una interfaz habilitada administrativamente cae operativamente. | Incidente |
| Interface saturated | Una interfaz funciona por encima del 80% de uso. | Alerta |
| Interface errors | Una interfaz registra más de 1 error por segundo. | Alerta |
| Transceiver not detected | Un óptico deja de detectarse en un puerto que sigue habilitado, durante dos sondeos seguidos. | Alerta |
| Transceiver past its alarm threshold | Una lectura de un óptico supera un umbral de alarma que informa el dispositivo, o el dispositivo señala una pérdida de señal o un fallo del transmisor. | Alerta |
| Transceiver RX power dropping | Un óptico recibe al menos 2 dB menos de luz que en su mejor día de los últimos 30. | Alerta |

Cuando el dispositivo recorre [tablas SNMP](#tablas-snmp) que declaran valores sanos, el paquete también añade un criterio **Fila de la tabla SNMP con problemas** por cada tabla así, con Row `*`: un incidente por fila para los túneles, los vecinos de enrutamiento y los puntos de acceso de un controlador («IPsec Tunnels: row unhealthy», o «Access Points: row unhealthy» para un punto de acceso que desapareció de su controlador), y una alerta por fila para las tablas de hardware y las radios.

SNMP walk failing es una alerta y no un incidente a propósito: el dispositivo no está caído, así que despertar a alguien a las 2 de la madrugada por eso sería un error, pero su inventario dejó de actualizarse y alguien debería arreglar las credenciales. Nunca se dispara en un dispositivo solo con ping, porque el criterio no se evalúa cuando no hubo recorrido, ni en un dispositivo que no responde a nada, que es cosa de **Device unreachable**: también comprueba **Dispositivo accesible (ICMP)**.

También fija el estado del monitor en línea cuando coincide. Su alerta se resuelve en el primer sondeo cuyo recorrido funciona.

Las demás alertas del paquete no cambian ningún estado, y un criterio que no cambia ningún estado no decide ninguno: el estado lo dan los criterios que lo cambian, Device unreachable, Interface down y los incidentes de las tablas, y cuando ninguno de ellos coincide, el monitor está en su estado predeterminado, en línea. Así, un dispositivo que perdió un sondeo y volvió con un puerto por encima del 80 %, un puerto que registra errores, un óptico por encima de su umbral o un ventilador averiado está en línea en ese sondeo, con la alerta abierta. Antes seguía sin conexión mientras alguna de esas alertas siguiera coincidiendo, con su incidente resuelto y su página de estado en rojo: solo el primer criterio que coincidía decidía el estado. Los monitores creados antes a partir del paquete no necesitan ningún cambio para esto. Para que **SNMP walk failing** no salte en un dispositivo que no responde a nada, añade **Dispositivo accesible (ICMP)** en Verdadero a ese criterio en una plantilla o un monitor creados antes a partir del paquete; después usa **Sincronizar desde la plantilla** en los monitores de la plantilla. Los monitores de una política de alertas siguen su plantilla por sí solos.

Cada criterio del paquete comprueba algo propio, así que cada uno abre su propia alerta o su propio incidente, coincida lo que coincida en el mismo sondeo: un puerto por encima del 80 % y un puerto que registra errores en un mismo sondeo son **Interface saturated** e **Interface errors**, dos alertas, cada una de las cuales se resuelve cuando se soluciona su propio problema. Un criterio que añades y que comprueba lo mismo que uno del paquete con otro umbral, como un nivel crítico por encima del 95 % para **Interface saturated**, es un nivel de ese criterio: el dispositivo o el puerto recibe una sola alerta, la del que aparezca primero de los dos en la lista.

Los tres criterios de transceptores generan una alerta por puerto (`*`), y son alertas y no incidentes por la misma razón: un óptico apagado ya hace caer su interfaz, e Interface down avisa por eso, mientras que estos dicen por qué, o avisan antes de que ocurra. 2 dB es aproximadamente un tercio de la luz perdida: muy por encima de las pocas décimas de dB que oscila un enlace sano de un día a otro, y lo bastante pronto para limpiar un conector antes de que el enlace pierda su margen. Ninguno puede dispararse en un dispositivo que no informa ningún óptico.

Después de añadir el paquete, elige las gravedades y las políticas de guardia de cada criterio como siempre; los umbrales se editan como los de cualquier criterio que construyas tú.

## Traps SNMP

El sondeo detecta un problema en el siguiente sondeo; los traps lo detectan en segundos. Cada sonda ejecuta un receptor de traps SNMP que acepta traps e informs v1, v2c y v3 y los reenvía a OneUptime. Confirma cada inform que acepta, para que el dispositivo deje de reenviarlo.

```mermaid title="De un trap a un incidente"
flowchart TB
    Device["Dispositivo de red"]
    Probe["Receptor de traps de<br/>la sonda, UDP 162"]
    Match["OneUptime asocia la IP<br/>de origen a un dispositivo"]
    Monitors["Los monitores de dispositivo<br/>de red del dispositivo"]
    Incident["Incidente o alerta"]
    Device -->|"Trap"| Probe
    Probe -->|"Reenviado"| Match
    Match --> Monitors
    Monitors -->|"Criterio cumplido"| Incident
```

### Habilitar el receptor de traps

El receptor está activado por defecto y escucha en UDP 162. Configúralo en la sonda con variables de entorno:

| Variable de entorno | Descripción | Predeterminado |
| --- | --- | --- |
| `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | Ponla en `false` para desactivar el receptor de traps. | `true` |
| `PROBE_SNMP_TRAP_RECEIVER_PORT` | El puerto UDP en el que escucha el receptor. | `162` |
| `PROBE_SNMP_TRAP_RATE_LIMIT_PER_MINUTE` | Cuántos traps reenvía por minuto antes de descartar el resto. | `300` |
| `PROBE_SNMP_ENGINE_ID` | El ID de motor SNMPv3 de la sonda, en hexadecimal (de 5 a 32 octetos). Defínelo solo para conservar el ID de motor de un receptor al que esta sonda sustituye. | Derivado del ID de la sonda |

El límite es para todos los dispositivos juntos. Cuando se agota, los traps de un dispositivo que ha enviado menos de una décima parte siguen pasando, hasta otros tantos entre todos esos dispositivos, así que un dispositivo ruidoso no silencia a los demás. La sonda descarta el resto y anota en su registro cuántos, y qué dirección envió más. No confirma un inform que descarta, así que el dispositivo lo envía de nuevo.

Con la red del host, que usan todas las configuraciones de la página [Sondas personalizadas](/docs/probe/custom-probe), la sonda recibe los traps en la propia dirección del host. Sin ella, publica el puerto UDP para que los traps puedan llegar a la sonda:

```bash
docker run ... -p 162:162/udp oneuptime/probe
```

Fuera de Docker, un puerto inferior a 1024 necesita privilegios elevados: ejecuta la sonda con ellos, o pon `PROBE_SNMP_TRAP_RECEIVER_PORT` en un puerto superior a 1024 y envía allí los traps de tus dispositivos. Un fallo al enlazar el puerto se registra y nunca afecta al sondeo. La página de la sonda indica qué puerto no puede abrir, y la sonda lo intenta de nuevo cada 30 segundos.

`probe-1`, la sonda que ejecuta un OneUptime autoalojado con Docker Compose, usa la propia red del servidor y recibe los traps en su puerto 162. Si otro programa del servidor ocupa ese puerto, pon `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT=1162` en `config.env`, ejecuta `npm start` y envía los traps de tus dispositivos al puerto 1162. `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED=false` desactiva su receptor de traps.

Después apunta el destino de traps de tus dispositivos a la sonda; en Cisco IOS, por ejemplo:

```text
snmp-server host <probe-ip> traps version 2c <community>
```

### Traps e informs SNMPv3

Un trap SNMPv3 va firmado, y normalmente cifrado, con las claves de un usuario, así que una sonda solo lo acepta de un usuario que conoce: las credenciales SNMPv3 de los dispositivos asignados a ella y el perfil de credenciales predeterminado de cada sitio del que es la **Sonda predeterminada**. Cuentan las credenciales SNMP propias de cada dispositivo, su perfil de credenciales y el predeterminado de su sitio, así que un dispositivo sondeado por v2c puede enviar sus traps igualmente como el usuario SNMPv3 del sitio, y un dispositivo aún no añadido puede enviar sus traps como el de su sitio. No hay nada que configurar en la sonda:

1. Dale al dispositivo, a su perfil de credenciales o a su sitio el usuario SNMPv3 con el que el dispositivo envía sus traps: nombre de usuario, nivel de seguridad, y los protocolos y frases de contraseña de autenticación y privacidad (consulta [Credenciales SNMP y perfiles de credenciales](#credenciales-snmp-y-perfiles-de-credenciales)).
2. Dirige los traps SNMPv3 del dispositivo a la sonda. En Cisco IOS, por ejemplo:

   ```text
   snmp-server group TRAPS v3 priv
   snmp-server user san-monitor TRAPS v3 auth sha <auth-passphrase> priv aes 128 <priv-passphrase>
   snmp-server host <probe-ip> traps version 3 priv san-monitor
   ```

OneUptime entrega a cada sonda sus usuarios SNMPv3 cada treinta segundos, así que una credencial cambiada, un perfil cambiado o un dispositivo movido a otra sonda se aplica en menos de un minuto, mientras el receptor sigue escuchando. Las credenciales siguen cifradas en reposo, como para el sondeo, y la sonda las guarda solo en memoria y nunca las registra.

Cada usuario llega con las direcciones de los dispositivos que lo llevan, y la sonda prueba primero los usuarios de los dispositivos que tienen la dirección de origen de un trap, luego los demás, como mucho 64 usuarios de un mismo nombre por trap. Un dispositivo añadido por su nombre DNS aporta la dirección a la que se resuelve su nombre, consultada de nuevo cada cinco minutos, así que su usuario se prueba primero por muchos dispositivos que compartan su nombre de usuario, como ocurre con un usuario común a toda la flota con una frase de contraseña por sitio.

**Qué claves llegan a qué sonda.** Una sonda recibe exactamente estos usuarios SNMPv3, y ningún otro:

| Credenciales | Se entregan a |
| --- | --- |
| Las credenciales SNMPv3 propias de un dispositivo | La sonda a la que está asignado el dispositivo. |
| El perfil de credenciales que indica un dispositivo | La sonda a la que está asignado el dispositivo. |
| El perfil de credenciales predeterminado de un sitio | La sonda de cada dispositivo del sitio, y la propia **Sonda predeterminada** del sitio, incluso antes de que se añada un dispositivo del sitio. |

Los demás perfiles de credenciales de un proyecto, el predeterminado de otro sitio y el predeterminado de un sitio que solo hereda su sonda de un sitio padre no llegan a ninguna sonda. Los usuarios de un proyecto nunca llegan a la sonda de otro proyecto. Una sonda global recibe los usuarios de cada proyecto que la usa, cada uno con los proyectos que lo tienen, y un trap firmado con uno de ellos solo se guarda en un proyecto cuyas propias credenciales lo firmaron: los dispositivos de un proyecto nunca reciben los traps de otro proyecto, sea cual sea la dirección desde la que envían.

El receptor acepta los protocolos que usa el sondeo: autenticación MD5, SHA-1, SHA-256 y SHA-512, y privacidad DES, AES-128 y AES-256. Un trap debe llegar con al menos la seguridad para la que está configurado su usuario: los traps de un usuario authPriv se rechazan si llegan sin autenticar o sin cifrar.

**Traps, informs y el ID de motor de la sonda.** Un trap se autentica con el ID de motor SNMP del propio dispositivo, así que no hay nada que configurar. Un inform se autentica con el ID de motor de la sonda, que la mayoría de los dispositivos descubren por sí mismos. Algunos necesitan que se escriba: en Cisco IOS, introduce `snmp-server engineID remote <probe-ip> <engine-id>` antes de crear el usuario. Abre **Monitores → Ajustes → Sondas** y elige la sonda: su tarjeta **Traps SNMP** muestra el ID de motor para copiarlo. El de una sonda global está en la columna **ID de motor SNMPv3** de la lista **Sondas globales** de esa misma página, y en la página **Registros** de cada dispositivo que la usa. Se deriva del ID de la sonda, así que se mantiene igual tras reinicios, actualizaciones y entre réplicas de la sonda; define `PROBE_SNMP_ENGINE_ID` para elegir otro.

Los informs se confirman, tanto en v2c como en v3. Un inform reenviado porque se perdió su confirmación se confirma de nuevo y se registra una sola vez.

**La ventana de tiempo.** Como `snmptrapd` de Net-SNMP, el receptor rechaza un trap cuyos boots y tiempo de motor retroceden más de 150 segundos respecto al último trap del dispositivo: una copia repetida o retrasada, o un dispositivo que se reinició sin contar el reinicio en sus boots de motor. Un inform debe estar a menos de 150 segundos del tiempo propio de la sonda.

**Los traps SNMPv3 rechazados** nunca se reenvían, y no se guarda ni se registra nada de lo que contenían: solo de dónde vinieron, con qué usuario se enviaron y por qué. La tarjeta **Traps SNMP** de la sonda muestra los del último día, como «Fallaron 12 traps SNMPv3 de 10.20.0.5: usuario desconocido «san-monitor»», cada uno con los dispositivos de los que vino, enlazados a sus páginas, y lo que hay que cambiar. La tarjeta solo nombra los dispositivos que puedes leer, así que quien puede leer la sonda pero no sus dispositivos ve cada rechazo por su dirección. Las páginas **Vista general** y **Registros** de un dispositivo dicen lo mismo de los traps que vinieron del dispositivo: de su nombre de host, de una de sus **Otras direcciones** o de la dirección a la que se resuelve su nombre DNS, que OneUptime consulta al asociar los traps con los dispositivos. Allí, un inform enviado a otro ID de motor muestra junto a él el ID de motor de la sonda, para copiarlo. Un trap aceptado desde esa dirección con ese usuario lo borra.

Una sonda que ejecuta varias réplicas tiene un receptor de traps en cada una, y cada una ve solo los traps que le llegan. La tarjeta los muestra todos juntos: los rechazos de cada réplica, contados entre todas, cuándo alguna de ellas aceptó un trap por última vez y por qué una no puede escuchar, si alguna no puede. Una réplica que deja de informar, como un pod que se ha sustituido, desaparece en menos de dos minutos.

Una sonda global sirve a muchos proyectos, así que no tiene esa tarjeta. Lo que rechaza se reparte por proyecto al llegar, y cada proyecto ve solo los rechazos de las direcciones de sus propios dispositivos, escritas o resueltas a partir de sus nombres DNS, en las páginas de esos dispositivos. Un rechazo desde una dirección que no tiene ningún dispositivo de la sonda, o que tienen dispositivos de más de un proyecto, sea como sea que cada uno la tenga, no se muestra a ningún proyecto: un nombre DNS que se resuelve a una dirección que tiene el dispositivo de otro proyecto no muestra el rechazo a ninguno de los dos. Un trap enviado con un nombre de usuario que tu proyecto no tiene aparece como usuario desconocido, encuentre lo que encuentre la sonda además, porque eso es lo que tu proyecto cambiaría.

| Motivo | Qué cambiar |
| --- | --- |
| Usuario desconocido | Ningún dispositivo de la sonda tiene un usuario SNMPv3 con ese nombre. Agrégalo a las credenciales del dispositivo, a su perfil de credenciales o al predeterminado de su sitio, o corrige el nombre en el dispositivo. |
| Frase de contraseña o protocolo de autenticación incorrectos | Haz que la frase de contraseña y el protocolo de autenticación del dispositivo sean los mismos que OneUptime tiene para ese usuario. |
| Frase de contraseña o protocolo de privacidad incorrectos | Haz que la frase de contraseña y el protocolo de privacidad del dispositivo sean los mismos que OneUptime tiene para ese usuario. |
| Fuera de la ventana de tiempo | El reloj del motor del dispositivo retrocedió. Sus traps se vuelven a aceptar en cuanto cuenta un reinicio en sus boots de motor. |
| Enviado a otro ID de motor | Se envió un inform a otro ID de motor distinto del de la sonda. Dale al dispositivo el ID de motor de la sonda. |
| Menos seguridad de la configurada para el usuario | Ajusta el nivel de seguridad de los traps del dispositivo al que OneUptime tiene para el usuario. |

En el historial de traps, un trap SNMPv3 indica lo que llegó, junto a su OID y sus varbinds: la versión 3, el usuario con el que se autenticó, si además estaba cifrado y el ID de motor del dispositivo que lo envió.

### Cómo se asocian los traps a los monitores

Los traps se asocian a través del inventario de dispositivos:

1. Un trap llega al receptor de una sonda, que espera hasta un segundo a otros y los reenvía juntos a OneUptime, en el orden en que los recibió.
2. OneUptime busca los dispositivos de red asignados a esa sonda cuyo nombre de host, o una de cuyas **Otras direcciones**, es la dirección IP de origen del trap, o cuyo nombre DNS se resuelve a ella.
3. El trap se registra en el historial de traps del dispositivo, y cada monitor de dispositivo de red de un dispositivo que coincide lo evalúa frente a sus criterios, normalmente un filtro **Trap SNMP recibido (OID del trap)**. En un servidor autoalojado con la ingesta de telemetría desactivada (`DISABLE_TELEMETRY_INGESTION=true`), los traps no se registran, pero los monitores siguen evaluándolos y generando incidentes y alertas. El registro de un trap pasa por los [filtros de descarte y las reglas de depuración](/docs/telemetry/drop-filters-and-scrub-rules) del proyecto y por sus [canalizaciones de registros](/docs/telemetry/log-pipelines) como cualquier otro; los monitores evalúan el propio trap, también cuando su registro se descarta.

La asociación se hace por dirección, no por credenciales, así que un dispositivo solo con ping puede recibir traps v1 y v2c igualmente: un dispositivo del que no tienes credenciales de lectura puede enviarlos. Un trap SNMPv3 necesita además el usuario con el que está firmado (consulta [Traps e informs SNMPv3](#traps-e-informs-snmpv3)), y luego se asocia también por su dirección, y por quién lo firmó cuando varios dispositivos comparten la dirección. Registra el dispositivo con la dirección desde la que envía traps, o añade esa dirección a sus **Otras direcciones** en su página **Ajustes**. Los traps genéricos de SNMPv1 (coldStart, linkDown, linkUp, etc.) se convierten en sus OID de notificación SNMPv2 estándar, así que linkDown coincide con el OID de trap `1.3.6.1.6.3.1.1.5.3` sea cual sea la versión de SNMP.

Un dispositivo añadido por su nombre DNS se asocia por la dirección en la que su sonda lo sondeó por última vez y por la dirección a la que se resuelve su nombre, que OneUptime consulta con el propio resolvedor del servidor cuando ningún dispositivo tiene la dirección del trap como nombre de host ni entre sus **Otras direcciones**. Consulta los nombres de una sonda de dos en dos, así que el resto del servidor nunca los espera. Cada respuesta se guarda cinco minutos y luego se vuelve a consultar en segundo plano mientras sigue valiendo, y mientras el DNS no responde, la última respuesta sigue valiendo hasta un día. Un nombre que no obtiene respuesta se vuelve a preguntar a los treinta segundos. Un trap que puede venir de un dispositivo cuyo nombre aún no tiene respuesta la espera hasta diez minutos, y los traps que le siguen desde la misma dirección esperan detrás de él, así que se evalúan en orden. Los mensajes de syslog y los registros de flujo que la sonda reenvía se asocian de la misma manera, pero esperan como mucho cinco segundos; los nombres que para entonces no tienen respuesta siguen resolviéndose para los que vienen después.

**Dispositivos que envían desde una misma dirección.** Algunos dispositivos envían sus traps desde una dirección que comparten: blades desde la dirección de gestión de su chasis, miembros de un clúster desde una dirección virtual, dispositivos detrás de un NAT. Un trap v1 o v2c no lleva nada más que esa dirección, y va a cada dispositivo que la tiene, así que un monitor de cada uno puede abrir un incidente. Un trap SNMPv3 va firmado, y va al dispositivo del que vino. De los dispositivos que tienen su dirección, va solo a los de un proyecto cuyas credenciales lo firmaron, luego a aquel cuyos sondeos leen el ID de motor desde el que se envió, luego al que lleva las credenciales que lo firmaron. La **Vista general** de un dispositivo muestra su propio **ID de motor SNMPv3** en cuanto un sondeo lo lee, sea cual sea la versión de SNMP con la que se sondea el dispositivo: un sondeo SNMPv3 lo obtiene del agente del dispositivo, y un sondeo v1 o v2c le pide al agente su `snmpEngineID` con la comunidad del dispositivo o, cuando la vista SNMP de la comunidad lo deja fuera, mediante el descubrimiento de motor de SNMPv3 en la dirección del dispositivo, que no necesita credenciales. Solo el propio sondeo de un dispositivo lo fija, nunca un trap. Así que da a cada dispositivo su propio usuario SNMPv3, o deja que sus sondeos lean su ID de motor: los dispositivos que comparten el usuario predeterminado de un sitio se distinguen en cuanto todos menos uno se han sondeado. Un trap que nada distingue va a cada dispositivo que tiene la dirección, como un trap v2c.

**Un dispositivo aún no añadido.** Un trap desde una dirección que no es de ningún dispositivo se guarda como procedente de un origen desconocido, y la página **Eventos** de la red lista la dirección en **Envía syslog o traps SNMP y aún no es un dispositivo**, tanto si el trap es un evento como si es un trap propio de un fabricante que solo está en Registros. **Añadir como dispositivo**, ahí o en su evento, abre el formulario con la dirección y la sonda ya rellenadas. En la sonda propia de un proyecto se guarda cada uno de esos traps. En una sonda global solo se guarda un trap SNMPv3 firmado con las credenciales de un proyecto, en ese proyecto, mientras tenga un dispositivo en la sonda o un sitio del que sea la sonda predeterminada: un trap v1, v2c o sin autenticar podría ser de cualquiera, y no se guarda en ninguna parte. Un trap firmado con el perfil de credenciales predeterminado de un sitio rellena también ese sitio, así que al nuevo dispositivo lo sondea la sonda predeterminada del sitio con ese perfil, como a sus vecinos.

#### Ejemplo: generar un incidente con linkDown

- **Tipo de filtro**: SNMP Trap Received (Trap OID)
- **Condición de filtro**: Igual a
- **Valor**: `1.3.6.1.6.3.1.1.5.3`

El filtro también ofrece Contiene, Empieza por y Termina en, así que un solo criterio puede detectar una familia de traps de empresa por prefijo de OID.

#### Ejemplo: distinguir eventos que comparten un mismo OID de trap

Algunos fabricantes envían cada evento como el mismo trap y ponen el evento en una varbind de texto: cada notificación de un Sophos Firewall es `sfosNotification` (`1.3.6.1.4.1.2604.5.1.8.1.1`) con el mensaje en `sfosTrapMessage` (`1.3.6.1.4.1.2604.5.1.8.1.2`). Combina los dos en un criterio:

- **Trap SNMP recibido (OID del trap)**: Igual a `1.3.6.1.4.1.2604.5.1.8.1.1`
- **Valor del varbind del trap SNMP**: OID de varbind `1.3.6.1.4.1.2604.5.1.8.1.2`, Contiene `IPSec`

Un filtro negativo (No contiene, Distinto de, Está vacío) solo se cumple cuando ninguna varbind del alcance coincide con su forma positiva. Deja vacío el OID de varbind para buscar en todas las varbinds que lleva el trap.

## Variables de plantilla para alertas

Las plantillas de incidentes y alertas de un monitor de dispositivo de red pueden usar estas variables:

| Variable | Descripción |
| --- | --- |
| `{{isOnline}}` | Si el dispositivo es accesible por ping o SNMP (true o false) |
| `{{responseTimeInMs}}` | La duración del recorrido SNMP en milisegundos |
| `{{failureCause}}` | El mensaje de error cuando el recorrido SNMP falló |
| `{{isTimeout}}` | Si el recorrido SNMP agotó el tiempo de espera (true o false) |
| `{{oidResponses}}` | Las respuestas de los OID, como array |
| `{{OID_NAME}}` | El valor de un OID, por su nombre: `{{sysUpTime}}` |
| `{{sysName}}` | El nombre del dispositivo del grupo de sistema SNMP |
| `{{sysDescr}}` | La descripción del dispositivo del grupo de sistema SNMP |
| `{{sysObjectId}}` | El OID de empresa del fabricante (la huella del dispositivo) |
| `{{sysLocation}}` | La ubicación del dispositivo del grupo de sistema SNMP |
| `{{downInterfaces}}` | Las interfaces activas administrativamente pero caídas operativamente, cada una con `name`, `alias` e `interfaceIndex` |
| `{{interfacesTotal}}` | Cuántas interfaces se recorrieron |
| `{{interfacesUp}}` | Las interfaces activas administrativa y operativamente |
| `{{interfacesDown}}` | Las interfaces activas administrativamente pero caídas operativamente |
| `{{interfaceWalkFailure}}` | El mensaje de error cuando el recorrido de interfaces falló |
| `{{trapOid}}` | El OID del trap, en las comprobaciones que disparó un trap |
| `{{trapSourceIp}}` | La dirección de la que vino el trap, en las comprobaciones que disparó un trap |
| `{{trapVarbinds}}` | Las varbinds que llevaba el trap, cada una con `oid` y `value` |
| `{{trapInterface}}` | La interfaz de la que trata un trap: el nombre que lleva, o el que el recorrido del dispositivo registró para su índice |
| `{{trapAlarmCounter}}` / `{{trapAlarmDirection}}` | En una alarma RMON (una alarma de port-monitor de MDS), el contador que superó su umbral, y `rising` o `falling` |
| `{{trapAlarmValue}}` / `{{trapAlarmThreshold}}` | En una alarma RMON, el valor del contador y el umbral que superó |
| `{{tables.<key>.rowCount}}` | Las filas recorridas en una [tabla SNMP](#tablas-snmp), por su clave: `{{tables.ipsec_tunnels.rowCount}}` |
| `{{tables.<key>.unhealthyRowCount}}` / `{{tables.<key>.unhealthyRows}}` | Las filas con un estado fuera de sus valores sanos, cada una con `name`, `index` y `values.<column>` |
| `{{tables.<key>.rows}}` | Cada fila (hasta 50), cada una con `name`, `index` y `values.<column>`, con los nombres de columna en minúsculas y los espacios como `_` |
| `{{snmpTable}}` / `{{snmpTableRow}}` | En una alerta por fila (Row `*`), la tabla y la fila de la que trata |

`{{isOnline}}` se rellena en cada sondeo. Todas las demás variables vienen del recorrido SNMP, así que en un sondeo solo con ping están todas vacías: escribe plantillas que empiecen por `{{isOnline}}` y el nombre del dispositivo si el alcance de una política puede incluir dispositivos sin credenciales. Las variables de interfaces y de sistema también necesitan el recorrido de interfaces activado, y las variables de trap solo se rellenan cuando un trap disparó la comprobación. Un título de incidente como este:

```text
{{downInterfaces.0.name}} on {{sysName}} is down
```

queda como «Gi0/1 on core-switch-01 is down». [Plantillas de incidentes y alertas](/docs/monitor/incident-alert-templating) explica las plantillas en general.

## Topología de la red

**Red → Topología → Topología del dispositivo** es un mapa en vivo de tu red, construido a partir de los vecinos LLDP que recopilan los recorridos de interfaces, completado con CDP en los parques Cisco. Los dispositivos gestionados aparecen rellenos y los pares LLDP no gestionados, huecos; el color de un nodo es el estado de su dispositivo, y hacer clic en un dispositivo gestionado lo abre.

Para que el mapa se rellene:

- Da credenciales SNMP a los dispositivos. Las tablas de vecinos vienen del recorrido, así que un dispositivo solo con ping aparece en el mapa pero no informa vecinos propios.
- Mantén **Recorrer interfaces** activado en los ajustes de sondeo de los dispositivos: las tablas de vecinos se recorren junto con las interfaces.
- Activa LLDP, o CDP en los dispositivos Cisco, en los propios dispositivos.
- En una red Meraki, conecte el panel. Una [conexión de Meraki](/docs/monitor/network-traffic#cisco-meraki-sin-netflow) dibuja los cables que Meraki conoce, incluidos los de un MX que solo responde a ping.

Haz clic en un par no gestionado y **Añadir al monitoreo** lo registra como dispositivo sondeado por sonda. Toma la sonda en la que coinciden sus vecinos, así que recibe ping desde su primer sondeo, y puedes añadir credenciales más tarde si resulta que tiene SNMP.

### Formas e iconos de los roles de dispositivo

Cada rol de dispositivo tiene una forma y puede tener un icono dibujado dentro, ambos definidos en **Red → Ajustes → Roles de dispositivo**. La forma dice dónde está un dispositivo en la red y el icono dice qué es, así que los roles que comparten forma, como una impresora, un quiosco y una caja, se distinguen de un vistazo.

Elige un icono entre los 29 que dibuja OneUptime: **En el mapa** muestra el rol como lo dibujará el mapa, y **Quitar icono** deja al rol solo con su forma. Un rol nuevo empieza con el icono que sugiere su nombre, así que «Lobby Kiosk» empieza con el quiosco. Los roles integrados traen sus iconos, y los roles creados antes de los iconos recibieron el que sugiere su nombre, cuando sugiere uno.

El mapa dibuja el icono en cuanto acercas lo bastante para leer los nombres, en lugar del recuento de interfaces, que sigue en la información emergente y en el panel. El icono también aparece en la leyenda, la exportación a PDF, la lista de dispositivos y las páginas de cada dispositivo. Los iconos los dibuja OneUptime, no se suben, así que toman el color del estado del dispositivo, se ven nítidos con cualquier zoom y se imprimen tal como se muestran.

Desde la API, el campo `topologyIcon` de un rol acepta una de estas claves: `router`, `switch`, `firewall`, `wireless-access-point`, `load-balancer`, `modem`, `cellular`, `internet`, `cloud`, `server`, `virtual-machine`, `storage`, `desktop`, `laptop`, `mobile-phone`, `tablet`, `ip-phone`, `printer`, `camera`, `display`, `speaker`, `barcode-scanner`, `pos-terminal`, `kiosk`, `ups`, `power`, `sensor`, `iot-device` y `door-access`. Las mayúsculas no importan, un valor vacío quita el icono y cualquier otro valor se rechaza.

### Dispositivos descubiertos

**Red → Topología → Dispositivos descubiertos** lista todos los dispositivos que tus switches, routers y controladores de red han visto, monitoreados o no. Se abre en **No monitoreado**, los dispositivos sobre los que aún falta decidir; **Monitoreado**, **Oculto en el mapa** y **Todos** muestran los demás. El botón **Dispositivos descubiertos** del mapa la abre y dice cuántos dispositivos no están monitoreados; en el mapa de un sitio, abre la lista de ese sitio. El **Nombre** de un dispositivo es la clasificación que le diste con **Editar clasificación**, si no su nombre de host, su dirección IP o su dirección MAC, nunca su fabricante. Junto a él están su **Dirección IP**, **Dirección MAC**, **Proveedor**, **Visto en** (el switch, su puerto y la VLAN), **Visto por última vez** y **Estado**: **Monitoreado**, con un enlace al dispositivo, **Solo descubierto**, **Oculto en el mapa** o **No visto recientemente**. La búsqueda encuentra un dispositivo por su nombre, dirección IP, proveedor o dirección MAC, con o sin separadores. **Visto por última vez** dice cuándo estuvo un dispositivo por última vez.

Selecciona dispositivos, o todos los que coinciden con la búsqueda, y luego:

- **Añadir al monitoreo** los importa como se importan los hosts de un escaneo (consulta [Importar lo que encontró un escaneo](#importar-lo-que-encontró-un-escaneo)), con las mismas opciones: cada cuánto se comprueban y si cada uno recibe un monitor de una plantilla de monitor. Un **Rol del dispositivo** dice qué son, y un **Perfil de credenciales SNMP** los recorre; sin perfil, un dispositivo recibe ping, y se recorre con el perfil predeterminado de su sitio cuando el sitio tiene uno. Cada dispositivo entra en el sitio donde se vio, conserva la dirección MAC con la que se vio y lo sondea la sonda del switch que lo vio. Un dispositivo ya añadido que aún no tiene monitor recibe uno de la plantilla que elijas, y nada más cambia en él: la ventana nombra por separado los dispositivos nuevos y los que reciben un monitor, y se abre en **Un monitor por dispositivo** cuando todos los dispositivos seleccionados ya están añadidos. Un dispositivo que ya tiene un monitor queda fuera, y también un dispositivo que aún no tiene dirección IP, hasta que la tabla ARP de un router o un controlador de red informe de una: la ventana nombra a ambos, con el motivo. Nada se añade dos veces: un dispositivo cuya dirección MAC ya pertenece a un dispositivo del proyecto, o cuya dirección IP ya pertenece a un dispositivo de su sitio, muestra **Ya añadido**. La importación se ejecuta en el servidor, así que puedes cerrar la ventana: la lista muestra la importación hasta que termina.
- **Ocultar del mapa** los quita del mapa de topología para todos en el proyecto, una vez que confirmas. No se elimina nada, y un dispositivo monitoreado nunca se oculta: el mapa lo dibuja como el dispositivo que es y su monitoreo no cambia. **Mostrar en el mapa** los devuelve, y **Mostrarlos**, junto al recuento de nodos ocultos del mapa, vuelve a mostrar de una vez todos los nodos ocultos del proyecto.

Los botones propios de una fila hacen lo mismo para un solo dispositivo. En el mapa, la dirección IP de un nodo se dibuja bajo su nombre, y la búsqueda encuentra un nodo también por su dirección IP o su dirección MAC, la escriba como la escriba un switch. Haz clic en un dispositivo descubierto en el mapa y su panel ofrece **Añadir al monitoreo**, que lo añade de la misma forma, además de **Ocultar del mapa**.

Un dispositivo que no se ha visto en 30 días se elimina de la lista y del mapa, salvo que esté monitoreado, clasificado o que alguien lo haya agregado o cambiado. La línea bajo la lista dice cuánto tiempo permanecen los dispositivos; los Propietarios del proyecto y los Administradores del proyecto lo cambian en **Más ajustes → Dispositivos no vistos → Eliminar después de**: 7, 14, 30, 60, 90, 180 o 365 días, o **Nunca**. La lista se comprueba cada hora, y nada de lo que vio un switch o un controlador se elimina mientras no informe de nada. Un dispositivo eliminado que se vuelve a ver regresa como uno nuevo, y se muestra en el mapa aunque antes estuviera oculto. Los dispositivos eliminados permanecen en la base de datos durante 30 días y después se eliminan para siempre, en todas las instalaciones, incluidas las autoalojadas.

### Elegir el diseño con el que se abre el mapa

**Opciones del mapa → Organizar el mapa** organiza el mapa como **Automático**, **Por capa de red**, **Concéntrico**, **Radial (hub and spoke)** o **Padre e hijo**. El mapa se abre con el diseño marcado como **Predeterminado**: **Automático** para todos los dispositivos y **Por capa de red** para un sitio, salvo que tu proyecto haya elegido un diseño para todos. Cualquiera puede cambiar de diseño mientras consulta el mapa; la próxima vez se abre de nuevo con el predeterminado.

Los Propietarios del proyecto y los Administradores del proyecto eligen el predeterminado: cambia a un diseño y selecciona **Establecer como predeterminado para todos**. A partir de entonces, todas las vistas del mapa de dispositivos se abren con él: **Topología del dispositivo**, un sitio en el **Mapa**, y la pestaña **Red** de **Topología**. En el diseño predeterminado, **Quitar predeterminado** devuelve cada mapa a su propio predeterminado. Las posiciones arrastradas se guardan para cada diseño en tu navegador, así que el mapa se abre con la disposición que hiciste en ese diseño.

### Orientarse en una red grande

En el diseño **Padre e hijo**, un dispositivo con seis o más dispositivos que no tienen nada debajo los dibuja en una cuadrícula compacta bajo él en lugar de en una fila larga, unidos por líneas en ángulo recto que no cruzan ningún dispositivo ni su nombre. El diseño elige la forma de cuadrícula que muestra todo el mapa en pantalla al mayor tamaño.

Un dispositivo que tiene algo debajo muestra un botón `−` bajo su nombre: selecciónelo para contraer la rama al dispositivo y al número de dispositivos que contiene, como `+24`, y seleccione ese número para expandirla de nuevo. **Contraer todas las ramas** y **Expandir todas las ramas**, junto a los botones de zoom, reducen el mapa a su esquema y lo vuelven a abrir. Su navegador recuerda las ramas contraídas de cada sitio.

Para ver una rama por sí sola, haga clic en su dispositivo y seleccione **Mostrar solo esta rama**. El mapa muestra ese dispositivo y todo lo que hay debajo, con la ruta desde la parte superior de la red en lo alto del mapa: seleccione un paso para ampliar la vista a la rama de ese dispositivo, o **Mostrar todo el mapa** para volver a verlo todo.

La búsqueda mueve el mapa a los dispositivos que encuentra. Las flechas junto al número de coincidencias, o Intro en el cuadro de búsqueda, van a cada coincidencia por turno y la marcan con un anillo. En el diseño **Padre e hijo**, la ruta desde la parte superior de la red hasta cada coincidencia queda resaltada, y una coincidencia dentro de una rama contraída también se cuenta, con un botón que abre las ramas en las que está.

Cuando ha arrastrado dispositivos, un selector en la parte superior del mapa cambia entre **Diseño personalizado · 2 movidos** y **Diseño original**: el diseño original es el mapa tal como lo organiza OneUptime, y su diseño personalizado se conserva hasta que vuelva a él. **Restablecer diseño** lo descarta.

### Exportar el mapa como PDF

**Exportar PDF**, en la parte superior del mapa, descarga el mapa que estás viendo como un PDF que puedes adjuntar a una evaluación, una solicitud de cambio o una revisión de incidente, o leer sin conexión. Todas las vistas del mapa de dispositivos lo tienen: **Topología del dispositivo**, un sitio en el **Mapa**, y la pestaña **Red** de **Topología**.

El PDF contiene:

- El mapa entero, no solo la parte que se ve en pantalla, dibujado en vectores para que se vea nítido con cualquier zoom. Cada dispositivo tiene su nombre, la forma de su tipo con el icono de su rol dentro, y el color de su estado (Up, Down o Unknown). Cada enlace se dibuja en su estado, y los dispositivos sin enlaces se agrupan bajo **No vinculado a nada**.
- Tu vista del mapa: la disposición que elegiste, los dispositivos que arrastraste y tus filtros — tipos de nodo ocultos, la VLAN de los endpoints, un filtro de salud o una búsqueda, que atenúa los dispositivos que no coinciden. La cabecera dice qué filtros estaban activos.
- La leyenda, y una cabecera con el proyecto, el sitio y la hora de la exportación.
- Dos tablas: cada dispositivo (tipo, clase, estado, fabricante y modelo, dirección, interfaces y número de enlaces), y cada conexión (el puerto de cada extremo, su estado, su uso y cómo se encontró).

Un sitio pequeño cabe en una página A4. Una red más grande recibe una primera página más grande, para que los nombres de los dispositivos sigan siendo legibles al acercarse, y las tablas siguen en páginas A4. El PDF siempre es claro, sea cual sea tu tema, y se genera en tu navegador a partir del mapa en pantalla. Su texto está en inglés: los nombres en escrituras que su fuente integrada no puede dibujar, como chino, japonés o cirílico, se sustituyen, y el PDF lo indica.

### Ping y traceroute desde el mapa

Hacer clic en un dispositivo gestionado del mapa abre su panel, y la sección **Conectividad** del panel responde a las dos preguntas que suelen seguir a «¿está activo?»: cómo ha ido, y si puedo alcanzarlo ahora mismo.

- **Tiempo de ida y vuelta, última hora** es un pequeño gráfico del tiempo de ida y vuelta del ping del dispositivo a partir de sus propios sondeos, con los valores actual, medio y máximo debajo y la peor pérdida de paquetes de la hora al lado. **Abrir métricas** abre la página **Métricas** del dispositivo. Un dispositivo que no ha recibido ping en la última hora muestra **No hay datos de ping en la última hora.**
- **Ping** envía cinco solicitudes de eco ICMP al dispositivo e informa de si respondió, del tiempo de ida y vuelta mínimo, medio y máximo, de la fluctuación y de la pérdida de paquetes. Un dispositivo que responde a algunas se da por accesible, con pérdida de paquetes.
- **Traceroute** informa de la ruta de la sonda al dispositivo salto a salto — el número del salto, el host que respondió y su tiempo de ida y vuelta —, con los saltos sin respuesta marcados como `* * *` y, cuando la ruta no llegó al dispositivo, el salto en el que se cortó.

Los dos se ejecutan desde la sonda asignada al dispositivo, no desde el servidor de OneUptime, así que la respuesta es la vista desde donde realmente se monitorea el dispositivo. La sonda recoge la solicitud en unos diez segundos y el resultado aparece en cuanto responde. Si la sonda no ha respondido en dos minutos, el panel lo dice y sugiere comprobar que la sonda está en línea y ejecuta una versión que admite diagnósticos. Un dispositivo sin sonda muestra, en lugar de los botones, una nota que remite a su página **Ajustes**. Ejecutar un diagnóstico requiere el permiso **Create Network Device Diagnostic**, que tienen los Miembros del proyecto; sin él, los botones se ocultan, pero el gráfico de ida y vuelta se sigue mostrando.

Los resultados se guardan dos días y después se eliminan. Las mismas herramientas están en la vista general del dispositivo, en la tarjeta **Conectividad**, justo debajo de su estado y de sus incidentes y alertas abiertos, para cuando llegas al dispositivo en lugar de al mapa. **Ping** y **Traceroute** están en la cabecera de la tarjeta y, junto al gráfico de ida y vuelta, **Última comprobación** muestra el último ping o traceroute del dispositivo en la última hora, tuyo o de un compañero: hace cuánto se ejecutó, quién lo ejecutó y qué encontró. Una comprobación que aún espera a su sonda se retoma al abrir la página, y su resultado aparece en cuanto la sonda responde. Sin el permiso, los botones se ocultan, pero la última comprobación se sigue mostrando.

### Dispositivos solo con ping y su puerto de switch

Una caja registradora, un terminal telefónico, un quiosco o una cámara no hablan LLDP ni CDP, así que nada de lo que informan puede ubicarlos en el mapa. Su switch sí lo sabe: cada switch recorrido informa su tabla de reenvío, qué MAC aprendió en qué puerto, y el mapa la usa para dibujar el cable del dispositivo, del switch al nodo propio del dispositivo, con el puerto y la VLAN donde se aprendió. El enlace se calcula a partir del último recorrido cada vez que se carga el mapa, así que cuando el dispositivo pasa a otro puerto u otro switch, el mapa lo sigue en el siguiente sondeo.

Para eso, el mapa tiene que saber qué MAC aprendida es la del dispositivo. Hay dos formas, y rara vez necesitas ninguna a mano:

- Desde una tabla ARP: cuando un router del sitio, o cualquier dispositivo recorrido cuyo recorrido devuelve una tabla ARP, tiene **Recopilar endpoints conectados** activado, la tabla asocia cada dirección a una MAC, y un dispositivo registrado cuyo nombre de host es esa dirección recibe su **Dirección MAC**. Una MAC aprendida así se corrige cuando un recorrido posterior asocia la dirección a otra MAC; una MAC que escribiste tú nunca se toca. Los dispositivos registrados por dirección IP, como los importa el descubrimiento, no necesitan nada más.
- Escribiéndola: define la **Dirección MAC** en el dispositivo, en su página **Ajustes** o en la tarjeta de la vista general, cuando su nombre de host es un nombre DNS o ningún router del sitio se recorre. Se acepta cualquiera de las grafías habituales.

El switch del que cuelga el dispositivo también necesita **Recopilar endpoints conectados** activado: de ahí sale el puerto. Las direcciones se asocian dentro del sitio del dispositivo, porque cada sucursal tiene su `10.0.0.5`; una MAC coincide sea cual sea el sitio.

Una [conexión de Meraki](/docs/monitor/network-traffic#cisco-meraki-sin-netflow) hace todo esto sin nada que activar. La lista de clientes de Meraki indica en qué switch y puerto está cada cliente, así que un dispositivo se coloca en cuanto ese switch es un dispositivo de red aquí, en el mismo sitio. La lista también le da al dispositivo su dirección MAC, y el nombre que Meraki da a un cliente es el nombre del dispositivo en **Dispositivos descubiertos** y en el mapa, salvo que le des una clasificación propia. Se lee cada dos horas, así que un dispositivo nuevo puede tardar ese tiempo en aparecer. Mientras Meraki informa de un cliente, su puerto prevalece sobre una tabla de reenvío recorrida, porque Meraki distingue un puerto de acceso de un enlace ascendente. Un cliente Wi-Fi se coloca en su punto de acceso solo si es un dispositivo de aquí: los teléfonos de una red de invitados quedan fuera del mapa.

La vista general del dispositivo tiene una tarjeta **Conectado a** que nombra el switch, el puerto y la VLAN. Un switch, router o firewall que informa de sus vecinos por LLDP o CDP los muestra ahí en su lugar: su propio puerto, el vecino (un enlace cuando es un dispositivo de aquí) y el puerto del otro extremo, con **Abrir el mapa** al lado. En el mapa, el panel del dispositivo muestra lo mismo bajo **Conectado a**, y el panel del enlace indica que se aprendió de la tabla de reenvío del switch. La vista padre-hijo dibuja el dispositivo bajo su switch. Un enlace que dibujaste a mano en **Enlaces del dispositivo** para el mismo par se fusiona con el aprendido en lugar de duplicarlo: el puerto aprendido sustituye a uno mal escrito, y se conserva un padre que hayas definido en el enlace dibujado a mano.

![Vista de topología padre-hijo que dibuja una caja registradora solo con ping bajo su switch mediante un enlace aprendido](/docs/static/images/NetworkTopologyLearnedLink.png)

![El panel del enlace explica que el switch aprendió la dirección MAC del dispositivo en el puerto Gi0/4](/docs/static/images/NetworkTopologyLearnedLinkDrawer.png)

![La tarjeta Conectado a de la vista general de un dispositivo nombra el switch, el puerto y la VLAN](/docs/static/images/NetworkDeviceConnectedToCard.png)

## Buenas prácticas

- **Registra todo y añade credenciales donde puedas.** Un dispositivo sin credenciales SNMP sigue teniendo un estado, un sitio y un lugar en el mapa, así que no dejes nada fuera mientras buscas una cadena de comunidad.
- **Define valores predeterminados de monitoreo en tus sitios.** Una sonda predeterminada y un perfil de credenciales predeterminado por sitio permiten añadir un dispositivo nuevo solo con su dirección, y una rotación de credenciales de todo un sitio es una sola edición.
- **Prefiere los perfiles de credenciales a las credenciales por dispositivo, y SNMPv3 a v2c.** Rotar una cadena de comunidad toca entonces un perfil en lugar de cientos de dispositivos, y v3 añade autenticación y cifrado.
- **Descubre y después importa.** Un escaneo de descubrimiento es más rápido y menos propenso a errores que añadir dispositivos a mano, y todo lo que encuentra se sondea desde que se importa.
- **Deja escritas las alertas de una flota como una política.** Una política cubre los dispositivos que vas a descubrir además de los que ya tienes; los monitores hechos a mano solo cubren los que tenías.
- **Registra los dispositivos con la dirección desde la que envían traps**, o lista esa dirección en **Otras direcciones**: los traps se asocian por IP de origen.
- **Mantén el recorrido de interfaces activado en switches y routers, y activa la recopilación de endpoints conectados en los switches y el router de cada sitio.** El recorrido de interfaces alimenta las alertas de interfaces, el uso y el mapa; los recorridos de endpoints ubican cada dispositivo solo con ping en el puerto al que está conectado.
- **Reserva la anulación con monitor vinculado para el equipo que ninguna sonda puede alcanzar.** Desactiva el sondeo, y con él las interfaces, el inventario y las métricas propias del dispositivo.

## Solución de problemas

:::details Un dispositivo se queda en Pendiente
Un dispositivo muestra **Pendiente** mientras nada ha informado todavía sobre él. Lee el calificativo junto al estado:

- **Sondeo desactivado**: vuelve a activar **Sondeo habilitado**. Nada sondea el dispositivo hasta entonces.
- **Sin sonda**: asigna una sonda. Nada sondea el dispositivo hasta entonces.
- **Sin monitor**: el dispositivo tiene la [anulación con monitor vinculado](#la-anulación-con-monitor-vinculado) sin nada vinculado. Vincula un monitor, o usa **Switch to Probe Polling** para que su sonda le haga ping.
- Ningún calificativo: el dispositivo tiene sonda y espera su primer sondeo. En una flota grande, una sonda reparte un número limitado de dispositivos por ciclo, así que el primer sondeo puede tardar más que el intervalo del dispositivo.

Un dispositivo que solo recibe ping también sigue en Pendiente cuando su sonda no puede enviar pings y el dispositivo tampoco responde en el puerto TCP `80`. La página de la sonda indica en **Autocomprobaciones** si puede y, si no, por qué.

Si un dispositivo solo con ping se queda en Pendiente durante horas mientras los dispositivos con credenciales de la misma sonda van bien, comprueba la versión de esa sonda. Una sonda anterior al sondeo con ping primero no puede hacer ping a un dispositivo, y darle un dispositivo sin credenciales la haría recorrerlo con una comunidad predeterminada y dar por caído un dispositivo sano. Por eso el servidor retiene los dispositivos solo con ping de una sonda antigua y registra un aviso por lote con el nombre de la sonda y cuántos dispositivos retuvo. Esos dispositivos siguen en Pendiente, esperando a la vista y nunca caídos por error, hasta que se actualice la sonda; entonces informan en el siguiente ciclo sin hacer nada más.
:::

:::details Un dispositivo está Activo pero marcado con «SNMP fallando»
El dispositivo responde al ping y su recorrido SNMP no. Por orden de probabilidad:

- Las credenciales son incorrectas o se rotaron. Revisa la [cadena de credenciales](#credenciales-snmp-y-perfiles-de-credenciales): las credenciales propias del dispositivo prevalecen sobre su perfil, que prevalece sobre el de su sitio.
- SNMP no está habilitado en el dispositivo, o el agente se detuvo.
- Una ACL o un firewall bloquea UDP 161 desde la sonda.
- En v3, el usuario, el protocolo o la clave de autenticación, el protocolo o la clave de privacidad, o el nivel de seguridad no coinciden con el dispositivo.

Mientras tanto, el dispositivo conserva sus últimas interfaces y su último inventario: están congelados, no borrados, que es justo lo que te dice la marca.
:::

:::details La columna Interfaces muestra «Sin SNMP»
El dispositivo se sondeó y no se intentó ningún recorrido, porque no se encontraron credenciales utilizables en ningún punto de su cadena. Añade credenciales en el dispositivo, apúntalo a un perfil de credenciales o define un perfil predeterminado en su sitio. Es un estado normal para un teléfono, una cámara o una PDU: no todos los dispositivos necesitan recorrerse.
:::

:::details Las interfaces no aparecen en un dispositivo con credenciales
- Comprueba que **Recorrer interfaces** está activado en los ajustes de sondeo del dispositivo.
- Revisa la variable de plantilla `{{interfaceWalkFailure}}` y los registros del monitor: puede que el dispositivo restrinja el subárbol IF-MIB para tus credenciales.
:::

:::details Un dispositivo solo con ping no aparece conectado a su switch
El mapa dibuja el cable de un dispositivo solo con ping a partir de la tabla de reenvío de su switch, para lo cual tienen que encajar tres cosas:

- El switch recopila endpoints: **Recopilar endpoints conectados** activado en sus ajustes de sondeo, con credenciales que permitan que el recorrido funcione. La vista general del dispositivo muestra una tarjeta **Conectado a** en cuanto un switch lo ha aprendido.
- Se conoce la MAC del dispositivo: su **Dirección MAC** está definida, o un router del sitio recopila endpoints y el nombre de host del dispositivo es la dirección que asocia la tabla ARP de ese router. Un dispositivo registrado por nombre DNS sin MAC no se puede asociar, así que escribe la MAC.
- El mismo sitio: una dirección solo se asocia a un dispositivo del mismo sitio que el switch que la aprendió. Un dispositivo sin sitio solo se asocia por dirección cuando ese switch tampoco tiene sitio; si el switch está en un sitio, pon el dispositivo en el mismo. Una MAC coincide sea cual sea el sitio.

El panel del dispositivo en el mapa indica cuál de estas cosas falta. En una red Meraki, la lista de clientes de Meraki sustituye a las dos primeras: compruebe que el switch es un dispositivo de red aquí, en el mismo sitio, y cuente dos horas para que aparezca un dispositivo nuevo.

Si el dispositivo está detrás de un switch no gestionado o de un hub, el switch gestionado aprende todas las MAC que hay detrás en un solo puerto, y ese es el puerto que dibuja el mapa: la realidad física vista desde el switch gestionado.
:::

:::details Solo se importaron algunos dispositivos descubiertos
Una importación desde **Revisar resultados** responde a esto en su último paso: cada host que no importó y cada dispositivo que importó sin su monitor aparecen bajo el motivo, y un reintento vuelve a intentar solo los hosts que fallaron. Para verla más tarde, haz clic en **Revisar resultados** en el escaneo y luego en **Ver resultados**.

Para una regla de importación automática, el informe de la ejecución responde a esto, en el diálogo que se abre al terminar una ejecución y no en un registro. Una ejecución que se detuvo en su límite de lote lo dice y nombra lo que falta: pulsa de nuevo **Ejecutar regla** y continúa donde se detuvo. Una ejecución que terminó pero reclamó menos hosts de los que esperabas dice adónde fue el resto: vetado por una regla de exclusión, ya registrado en esa dirección, o no coincidente con los criterios de la regla.

Si están todos los dispositivos pero no los monitores: los dispositivos y los monitores son trabajos separados, así que una regla que recibió su plantilla de monitor después de importar sus dispositivos informa cero dispositivos importados y solo monitores creados. Es la regla haciendo exactamente el trabajo que quedaba, no una importación fallida; consulta [Importar automáticamente con reglas de importación automática](#importar-automáticamente-con-reglas-de-importación-automática).
:::

:::details Una tabla SNMP no muestra filas
- El dispositivo no devolvió nada bajo esos OID de columna. Recorre uno desde la red de la sonda (`snmpwalk -v2c -c <community> <device> <column OID>`): una columna que el dispositivo no implementa no tiene filas.
- Puede que la vista SNMP de tus credenciales no incluya ese subárbol; un usuario v3 restringido a menudo solo ve el grupo de sistema e IF-MIB.
- El estado de los túneles de Sophos requiere SFOS v20 o posterior; los recuentos de clientes de Cambium valen 0 antes del firmware 6.5.3.
- Una tabla Wi-Fi sigue vacía hasta que se activa SNMP donde lo configura el fabricante (consulta [Fabricantes de Wi-Fi compatibles](#fabricantes-de-wi-fi-compatibles)); los puntos de acceso Juniper Mist y los puntos de acceso AOS 10 de Aruba Central no responden a SNMP en absoluto.
- Una tabla que aparece en **Waiting for the first walk** aún no se ha recorrido; aparece tras el siguiente sondeo SNMP correcto del dispositivo.
:::

:::details La tarjeta Transceptores no aparece
- El dispositivo no informa ningún óptico, o ninguno que exponga por SNMP. Recorre ENTITY-SENSOR-MIB desde la red de la sonda (`snmpwalk -v2c -c <community> <device> 1.3.6.1.2.1.99.1.1.1.1`): ninguna fila significa que el agente no informa los sensores de esa forma.
- **Recorrer interfaces** está desactivado en los ajustes de sondeo del dispositivo: los transceptores se leen con el recorrido de interfaces y se asocian a los puertos que encuentra.
- Puede que la vista SNMP de tus credenciales no incluya ENTITY-MIB ni la tabla de transceptores del fabricante; un usuario v3 restringido a menudo solo ve el grupo de sistema e IF-MIB.
- Un switch Cambium cnMatrix informa sus transceptores a partir del firmware 4.5.
:::

:::details Los traps no llegan
- Publica y permite UDP 162 hasta la sonda, o el puerto de `PROBE_SNMP_TRAP_RECEIVER_PORT`.
- Comprueba que el nombre de host del dispositivo, o una de sus **Otras direcciones**, es la dirección desde la que envía traps: así se asocian los traps a los dispositivos.
- Revisa la página y los registros de la sonda en busca de errores al enlazar el puerto: puerto en uso, o sin privilegios para un puerto inferior a 1024.
:::

:::details Se rechazan los traps SNMPv3
- Abre **Monitores → Ajustes → Sondas** y elige la sonda: su tarjeta **Traps SNMP** muestra cada origen rechazado con su motivo y lo que hay que cambiar.
- El usuario SNMPv3 debe pertenecer a un dispositivo asignado a esa sonda: sus propias credenciales, su perfil de credenciales o el predeterminado de su sitio. Un usuario de un dispositivo asignado a otra sonda no cuenta.
- Un inform necesita además el ID de motor de la sonda, que se muestra en la misma tarjeta. Un dispositivo al que se le dio uno incorrecto aparece como que envía a otro ID de motor.
- En una sonda global no hay esa tarjeta: las páginas **Vista general** y **Registros** de cada dispositivo muestran los rechazos que vinieron de él, también los de un dispositivo añadido por su nombre DNS.
- Tras un cambio, la sonda aplica los nuevos usuarios en menos de un minuto.
:::

:::details Probar SNMP desde la red de la sonda
Antes de añadir credenciales a un dispositivo, pruébalas con las herramientas de línea de comandos desde la propia red de la sonda:

:::tabs
@tab SNMP v2c
```bash
snmpget -v2c -c public 192.168.1.1 1.3.6.1.2.1.1.1.0
```
@tab SNMPv3
```bash
snmpget -v3 -u username -l authPriv -a SHA -A authpassword -x AES -X privpassword 192.168.1.1 1.3.6.1.2.1.1.1.0
```
:::

Una respuesta con la descripción del dispositivo significa que la sonda puede recorrerlo con esas credenciales.

Una vez añadido el dispositivo, su página **Recorrido SNMP** hace esa prueba por ti desde la sonda, con las credenciales que OneUptime guarda para él, y lista todo lo que responde el dispositivo: consulta [Encontrar OID con un recorrido SNMP](#encontrar-oid-con-un-recorrido-snmp).
:::

## Próximos pasos

:::cards
- [Sitios de red](/docs/monitor/network-sites): Agrupa los dispositivos en lugares y resume su salud a lo largo del árbol.
- [Tráfico de red](/docs/monitor/network-traffic): Ve quién habla con quién a partir de los registros de flujo de tus dispositivos.
- [Eventos de red](/docs/monitor/network-events): Ve lo que tus dispositivos notifican en su syslog, y recibe alertas sobre ello.
- [Guías por fabricante de red](/docs/monitor/network-vendor-guides): Sophos, Extreme y Cambium, de principio a fin.
- [Captura de paquetes](/docs/probe/packet-capture): Captura paquetes en la sonda de un dispositivo para Wireshark.
:::
