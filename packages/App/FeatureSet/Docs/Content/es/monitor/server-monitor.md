# Monitor de servidor / VM

Un monitor de servidor / VM vigila una máquina a través del agente de infraestructura de OneUptime (`oneuptime-infrastructure-agent`), un pequeño servicio que informa a OneUptime cada 30 segundos de la CPU, la memoria, los discos, la carga, la red y los procesos en ejecución. Esta página muestra cómo conectar el agente a un monitor de servidor / VM, qué informa el agente y cómo escribir los criterios que deciden cuándo el servidor está en línea o sin conexión.

> [!IMPORTANT]
> **Crear monitor** ya no ofrece **Servidor / VM**. Los monitores de servidor / VM que ya tiene siguen funcionando, y todo lo que hay en esta página se aplica a ellos. Para vigilar un servidor nuevo, cree en su lugar un [monitor de host](/docs/monitor/host-monitor): alerta sobre las métricas de host que envía el [colector OpenTelemetry en el host](/docs/telemetry/host-otel-collector).

:::cards
- [Conectar el agente](#conectar-el-agente): Instalarlo, darle la clave secreta del monitor e iniciarlo.
- [Qué informa el agente](#qué-informa-el-agente): CPU, memoria, discos, carga, red y procesos.
- [Criterios de monitoreo](#criterios-de-monitoreo): Decidir cuándo el servidor cuenta como en línea o sin conexión.
- [Solución de problemas](#solución-de-problemas): El agente no informa, o el monitor nunca pasa a sin conexión.
:::

## Cómo funciona

El agente se ejecuta como servicio del sistema. Cada 30 segundos recopila un informe y lo envía a su URL de OneUptime, firmado con la clave secreta del monitor. OneUptime guarda los valores como métricas del monitor y comprueba el informe con los criterios del monitor.

El silencio se comprueba por separado. Cada minuto, OneUptime vuelve a evaluar los criterios **En línea** de cada monitor de servidor / VM que no ha informado durante 3 minutos o más, y un servidor en silencio durante más tiempo del que permiten sus criterios (3 minutos de forma predeterminada) cuenta como sin conexión. Un monitor sin criterios **En línea** nunca se marca como sin conexión solo porque el agente se haya quedado callado. Lo que abrieron los demás criterios sigue abierto mientras tanto: un incidente por un disco lleno lo resuelve un informe posterior, no el silencio. Solo cuenta para ese silencio el tiempo en que OneUptime estaba recibiendo: el tiempo en que el propio OneUptime se reiniciaba, se actualizaba o se ponía al día no cuenta, como explica [Cuando OneUptime no recibe datos](/docs/monitor/when-oneuptime-is-not-receiving).

```mermaid title="Cómo obtiene sus datos un monitor de servidor / VM"
flowchart TB
    agent["Agente de infraestructura"] -->|"Informe cada 30 segundos"| oneuptime["OneUptime"]
    oneuptime --> criteria{"¿Se cumplen los criterios?"}
    sweep["Comprobación cada minuto"] -->|"Sin informe durante 3 minutos"| criteria
    criteria -->|"Sí"| outcome["Cambio de estado, alerta o incidente"]
```

## Antes de empezar

- Un monitor de servidor / VM en su proyecto.
- Permiso para editar monitores. La clave secreta, y los comandos de configuración que la contienen, solo se muestran a quienes pueden editar monitores.
- Acceso root (Linux, macOS) o de administrador (Windows) en el servidor. El agente se instala como servicio del sistema.
- Linux (systemd, OpenRC o SysV init), FreeBSD (x86-64), macOS o Windows en el servidor, en x86-64 o ARM64 ([Sistemas compatibles](#sistemas-compatibles)).
- HTTPS saliente desde el servidor hasta su URL de OneUptime, directamente o a través de un proxy HTTP.

## Conectar el agente

Los comandos de abajo usan `https://oneuptime.com` y `YOUR_SECRET_KEY`. Los comandos de configuración del propio monitor ya incluyen su URL de OneUptime y la clave secreta del monitor, así que cópielos del monitor cuando pueda.

:::steps
### Abrir los comandos de configuración del monitor

Vaya a **Monitores**, abra el monitor de servidor / VM y seleccione **Documentación**. Las tarjetas **Configura tu monitor de servidor (Linux/Mac)** y **Configura tu monitor de servidor (Windows)** contienen los comandos de este monitor. Hasta que el agente informe por primera vez, la **Vista general** del monitor también los muestra.

### Instalar el agente

:::tabs
@tab Linux
En Debian y Ubuntu, añada el repositorio apt de OneUptime e instale el agente desde él:

```bash
sudo install -m 0755 -d /etc/apt/keyrings
sudo curl -fsSL https://packages.oneuptime.com/gpg.key -o /etc/apt/keyrings/oneuptime.asc
sudo chmod a+r /etc/apt/keyrings/oneuptime.asc
echo "deb [signed-by=/etc/apt/keyrings/oneuptime.asc] https://packages.oneuptime.com/deb stable main" | sudo tee /etc/apt/sources.list.d/oneuptime.list
sudo apt-get update
sudo apt-get install oneuptime-infrastructure-agent
```

En RHEL, Rocky Linux, AlmaLinux, Fedora y Amazon Linux, añada el repositorio yum de OneUptime e instale el agente desde él. Use `yum` donde no haya `dnf`, y acepte la clave de firma de OneUptime cuando se le pida.

```bash
sudo curl -fsSL https://packages.oneuptime.com/rpm/oneuptime.repo -o /etc/yum.repos.d/oneuptime.repo
sudo dnf install oneuptime-infrastructure-agent
```

En cualquier otra distribución, use el script de instalación:

```bash
curl -sSL https://oneuptime.com/docs/static/scripts/infrastructure-agent/install.sh | sudo bash
```
@tab macOS
Instale el agente con Homebrew:

```bash
brew install oneuptime/tap/oneuptime-infrastructure-agent
```

O use el script de instalación:

```bash
curl -sSL https://oneuptime.com/docs/static/scripts/infrastructure-agent/install.sh | sudo bash
```
@tab Windows
En el **Símbolo del sistema** como administrador, instale el agente con winget:

```shell
winget install --id OneUptime.InfrastructureAgent --exact --scope machine
```

Después vuelva a abrir el **Símbolo del sistema** como administrador, para que `oneuptime-infrastructure-agent` esté en su ruta.

Sin winget, descargue el agente usted mismo:

1. Descargue el agente desde la [última versión en GitHub](https://github.com/OneUptime/oneuptime/releases/latest): `oneuptime-infrastructure-agent_windows_amd64.zip` para x64, o `oneuptime-infrastructure-agent_windows_arm64.zip` para ARM64.
2. Extraiga el archivo ZIP. Contiene `oneuptime-infrastructure-agent.exe`.
3. Abra el **Símbolo del sistema** como administrador en la carpeta en la que lo extrajo.

Para desplegar el agente con Intune, Configuration Manager o directivas de grupo, use `oneuptime-infrastructure-agent-amd64.msi` (o `oneuptime-infrastructure-agent-arm64.msi`) de la misma versión. Instala el agente en `C:\Program Files\OneUptimeInfrastructureAgent`, y un MSI más reciente lo actualiza en su lugar y lo vuelve a iniciar. Un MSI de una versión anterior no se puede actualizar: desinstálelo una vez antes.
:::

Cada opción instala la versión más reciente para su sistema operativo y su procesador (x86-64 o ARM64). Los repositorios apt y yum contienen los paquetes `.deb` y `.rpm` adjuntos a cada versión de GitHub, firmados con la clave de `https://packages.oneuptime.com/gpg.key`, y los paquetes colocan el binario en `/usr/bin`. Ejecutado con `sudo`, el script de instalación coloca el binario `oneuptime-infrastructure-agent` en `/usr/local/bin` (en `$HOME/bin` sin `sudo`) y lo descarga con `curl` o `wget`. En una instalación autoalojada, el script se sirve desde su propia URL de OneUptime.

### Conectarlo al monitor

:::tabs
@tab Linux
```bash
sudo oneuptime-infrastructure-agent configure --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com
```
@tab macOS
```bash
sudo oneuptime-infrastructure-agent configure --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com
```
@tab Windows
```shell
oneuptime-infrastructure-agent configure --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com
```
:::

`configure` guarda la clave secreta y la URL en el archivo de configuración del agente e instala el agente como servicio del sistema. Ambas opciones son obligatorias. En una instalación autoalojada, sustituya `https://oneuptime.com` por su propia URL.

Si el servidor accede a internet a través de un proxy, añada `--proxy-url`:

```bash
sudo oneuptime-infrastructure-agent configure --proxy-url=http://proxy.example.com:8080 --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com
```

### Iniciar el agente

:::tabs
@tab Linux
```bash
sudo oneuptime-infrastructure-agent start
```
@tab macOS
```bash
sudo oneuptime-infrastructure-agent start
```
@tab Windows
```shell
oneuptime-infrastructure-agent start
```
:::

Al iniciarse, el agente comprueba la clave secreta con OneUptime y envía su primer informe de inmediato. Mientras no puede alcanzar OneUptime, sigue intentándolo: de nuevo a los 5 segundos y luego el doble de tiempo cada vez, hasta más o menos una vez por minuto.

### Comprobar que informa

Ejecute `sudo oneuptime-infrastructure-agent status` (sin `sudo` en Windows): muestra `Service is running`. En OneUptime, la **Vista general** del monitor deja de mostrar los comandos de configuración en cuanto llega el primer informe, y su pestaña **Métricas** empieza a mostrar gráficos del servidor.
:::

## Referencia del agente

### Sistemas compatibles

El agente se ejecuta como servicio en Linux (systemd, OpenRC en Alpine/Gentoo/Artix, o SysV init), FreeBSD (`rc.d`), OpenBSD (`rc.d`/`rcctl` cuando se compila desde el código fuente), macOS (`launchd`) y Windows (servicio de Windows), en x86-64 y ARM64 (x86-64 para los archivos comprimidos precompilados de FreeBSD). Con cada versión se publican también paquetes `.apk` para Alpine Linux, junto a los `.deb` y `.rpm`. En cualquier otro sistema (como Termux/Android o un contenedor sin sistema init), el script de instalación se detiene antes de descargar nada, y `configure` antes de guardar nada, y ambos dicen por qué el agente no se ejecuta ahí.

Se publican archivos comprimidos precompilados para Linux (x86-64 y ARM64, binarios musl estáticos además de `.deb`, `.rpm` y `.apk`), FreeBSD (x86-64), macOS (x86-64 y ARM64) y Windows (x86-64 y ARM64). Los hosts OpenBSD pueden compilar `oneuptime-agent` desde el código fuente y gestionarlo de forma nativa con `rcctl`, mientras que los hosts Termux/Android pueden conservar el agente de la 18.7.0 (que ya no recibe correcciones): consulte [Actualización](/docs/installation/upgrading).

### Comandos

| Comando | Qué hace |
| --- | --- |
| `configure --secret-key=<key> --oneuptime-url=<url>` | Guarda la configuración e instala el agente como servicio del sistema. Añada `--proxy-url=<url>` para enviar los informes a través de un proxy. |
| `start` | Inicia el servicio. Se niega a iniciarse hasta que se haya ejecutado `configure`. |
| `stop` | Detiene el servicio. |
| `restart` | Reinicia el servicio. |
| `status` | Indica si el servicio está en ejecución o detenido. |
| `logs` | Muestra las últimas 100 líneas del registro del agente. `-n <lines>` muestra otro número de líneas, y `-f` sigue las nuevas. |
| `uninstall` | Elimina el servicio y borra el archivo de configuración del agente. |
| `help` | Enumera los comandos. |

Ejecútelos con `sudo` en Linux y macOS, y desde un **Símbolo del sistema** de administrador en Windows. Para cambiar la clave secreta, la URL o el proxy de un agente ya configurado, ejecute `stop` y `uninstall`, y luego `configure` y `start` de nuevo. Cada comando muestra lo que hizo, o por qué falló, y escribe lo mismo en el registro del agente. Si el servicio se detiene por un fallo, el gestor de servicios lo vuelve a iniciar; en Linux y Windows, a los dos minutos. Un servicio de Windows creado con el `configure` de un agente anterior solo se reinicia después de ejecutar `uninstall` y `configure` de nuevo.

### Archivos

| Archivo | Linux y macOS | Windows |
| --- | --- | --- |
| Configuración | `/etc/oneuptime-infrastructure-agent/config.json` | `%PROGRAMDATA%\oneuptime-infrastructure-agent\config.json` |
| Registro | `/var/log/oneuptime-infrastructure-agent/oneuptime-infrastructure-agent.log` | `%PROGRAMDATA%\oneuptime-infrastructure-agent\oneuptime-infrastructure-agent.log` |

Cuando el agente no puede escribir en estos directorios, usa `~/.oneuptime-infrastructure-agent/` en su lugar. Las variables de entorno `ONEUPTIME_AGENT_CONFIG_PATH` y `ONEUPTIME_AGENT_LOG_PATH` establecen cualquiera de las dos rutas de forma explícita.

### Actualización y desinstalación

Actualice el agente de la misma forma en que lo instaló:

| Instalado con | Actualizar |
| --- | --- |
| apt | `sudo apt-get update && sudo apt-get install --only-upgrade oneuptime-infrastructure-agent` |
| dnf o yum | `sudo dnf upgrade oneuptime-infrastructure-agent` |
| Homebrew | `brew upgrade oneuptime-infrastructure-agent` |
| winget | `winget upgrade --id OneUptime.InfrastructureAgent --exact` |
| MSI | Instale el MSI más reciente. |
| Script de instalación | Vuelva a ejecutar el script de instalación. |

Una actualización no reinicia el agente en ejecución, así que ejecute `restart` después. En Windows, ejecute `stop` antes de `winget upgrade` y `start` después: winget no puede reemplazar el programa mientras el servicio lo está ejecutando.

Para quitar el agente, ejecute primero `uninstall` y después quite el paquete con la herramienta con la que lo instaló, por ejemplo `sudo apt-get remove oneuptime-infrastructure-agent`.

## Qué informa el agente

Cada informe lleva el nombre de host del servidor y:

| Área | Qué se informa |
| --- | --- |
| CPU | Uso en %, número de núcleos, uso por núcleo y tiempo en user, system, idle, espera de E/S, steal, nice, IRQ e IRQ por software desde el informe anterior |
| Memoria | Memoria total, usada, libre y disponible, búferes y caché, uso en %, y swap total, usado, libre y uso en % |
| Discos | Para cada disco montado, salvo las imágenes de solo lectura (snaps, ISO) y `/dev`: ruta de montaje, dispositivo, sistema de archivos, espacio total, usado y libre, uso en % tal como lo cuenta `df`, bytes y operaciones leídos y escritos, y tiempo de E/S |
| Carga | Promedios de carga de 1, 5 y 15 minutos |
| Red | Para cada interfaz: bytes y paquetes enviados y recibidos, errores y descartes de entrada y salida; además de las conexiones establecidas y en escucha |
| Host | Sistema operativo, plataforma y versión, versión y arquitectura del kernel, tiempo de actividad, hora de arranque, virtualización y número de procesos |
| Procesos | Hasta 100 procesos, los que más CPU usan y después más memoria, y cualquier otro proceso que nombren los filtros de procesos del monitor: nombre, PID, comando, CPU en %, memoria, estado, hilos, usuario y hora de inicio; un proceso cuya línea de comandos no se puede leer, como un proceso protegido de Windows, sin su comando |

Los valores que el sistema operativo no proporciona se omiten, y un criterio sobre un valor que el informe no tiene no se cumple: un valor ausente no es 0. La pestaña **Métricas** del monitor muestra gráficos de disponibilidad, CPU, memoria, uso y E/S de disco, promedios de carga, swap, tráfico y errores de red, conexiones, tiempo de actividad y número de procesos.

En macOS, los volúmenes de un disco comparten su espacio libre, así que el uso de cada uno, como `/`, es el de todo el disco. Allí, `df` solo cuenta como usados los archivos de ese volumen.

## Criterios de monitoreo

Los criterios deciden cuándo el monitor está en línea, degradado o sin conexión, y cuándo abre una alerta o un incidente. Cada filtro de un criterio tiene un **Tipo de filtro**, una **Condición de filtro** y, en la mayoría de los tipos, un valor.

| Tipo de filtro | Qué comprueba | Condiciones de filtro |
| --- | --- | --- |
| En línea | Si el agente ha informado recientemente (en los últimos 3 minutos, de forma predeterminada) | Verdadero, Falso |
| Uso de CPU (en %) | Uso global de la CPU | Mayor que, Menor que, Mayor o igual que, Menor o igual que |
| Uso de memoria (en %) | Memoria en uso | Igual que la CPU |
| Uso de disco (en %) | Uso del disco indicado en **Ruta del disco** | Igual que la CPU |
| Uso de swap (en %) | Swap en uso | Igual que la CPU |
| Espera de E/S de la CPU (en %) | Parte del tiempo de CPU dedicada a esperar E/S | Igual que la CPU |
| Carga media (1 minuto) | Promedio de carga del último minuto | Igual que la CPU |
| Carga media (5 minutos) | Promedio de carga de los últimos 5 minutos | Igual que la CPU |
| Carga media (15 minutos) | Promedio de carga de los últimos 15 minutos | Igual que la CPU |
| Nombre del proceso del servidor | Si se está ejecutando un proceso con este nombre (sin distinguir mayúsculas) | Está en ejecución, No está en ejecución |
| Comando del proceso del servidor | Si se está ejecutando un proceso con exactamente esta línea de comandos (sin distinguir mayúsculas) | Está en ejecución, No está en ejecución |
| PID del proceso del servidor | Si se está ejecutando un proceso con este PID | Está en ejecución, No está en ejecución |

**Ruta del disco** admite un punto de montaje o un dispositivo, como `/`, `/mnt/data`, `C:\` o `/dev/sda1`; si se deja vacía, es `/`. Introduzca `*` para comprobar cada disco que informa el agente: cada disco que supera el umbral recibe su propia alerta, de modo que un segundo disco que se llena no queda oculto tras la alerta abierta del primero. Las mayúsculas y una `/` o `\` final no importan, y un dispositivo representa el disco montado desde él. Una ruta que no nombra ningún disco del que informe el agente no coincide. Cuando el agente no puede leer los procesos del servidor, su informe no tiene lista de procesos y ningún filtro de procesos coincide, compruebe que un proceso se está ejecutando o que no.

Un filtro de procesos comprueba todos los procesos del servidor, no solo los 100 que enumera un informe. Al iniciarse, y después cada 5 minutos, el agente pregunta a OneUptime por los nombres, líneas de comandos y PID que nombran los filtros de procesos del monitor, y cada informe añade un proceso por cada uno de ellos que encuentre entre los demás. Un filtro añadido o cambiado desde la última vez que preguntó el agente comprueba solo los procesos que enumera el informe hasta que el agente vuelva a preguntar: un proceso entre ellos se está ejecutando, y de un proceso fuera de ellos no se sabe si se ejecuta o no, así que no se cumple ninguna de las dos condiciones. Un agente de la versión 18.3.0 o anterior no pregunta, y un proceso fuera de los 100 que enumera cuenta como que no se está ejecutando: actualícelo para que se compruebe cada proceso.

### Evaluar durante un periodo de tiempo

**Evaluar estos criterios durante un periodo de tiempo** es una casilla aparte en el formulario de criterios, no una condición de filtro. Está disponible para **En línea** y para cada tipo de filtro numérico. Actívela para comparar un agregado – elegido en **Evaluar** (Promedio, Suma, Valor máximo, Valor mínimo, Percentil, Todos los valores, Cualquier valor, Recuento, Porcentaje, Cambios de estado, Comprobación anterior) sobre la ventana fijada en **En el último período de** – en lugar del valor de la última comprobación. En un filtro **En línea**, la ventana es el tiempo que el agente puede estar en silencio antes de que el servidor cuente como sin conexión.

La opción **Todos los valores** solo coincide cuando la ventana está realmente cubierta por datos. Un monitor recién creado, o uno cuyas comprobaciones dejaron de registrarse, no tiene historial suficiente para decir nada de los últimos N minutos, así que el criterio espera en lugar de coincidir con la única lectura que tiene. **Cualquier valor** es el ajuste para «avíseme en cuanto una sola comprobación supere el umbral» y sigue disparándose de inmediato.

**Si no hay datos** controla qué ocurre mientras la ventana no puede respaldar el criterio:

| Si no hay datos | Comportamiento | Úselo para |
| --- | --- | --- |
| **Ignore** (predeterminado) | El criterio no coincide. | Alertas de umbral habituales. |
| **Disparador** | Los datos que faltan se tratan como el problema. | Comprobaciones de tipo heartbeat, en las que el silencio es en sí un fallo. |
| **Treat As Zero** | La ventana se compara como un único cero. | Contadores, en los que «sin eventos» significa realmente cero. |

> [!TIP]
> La CPU y la carga tienen picos breves todo el tiempo. Evalúelas durante unos minutos con **Promedio** o **Todos los valores** en lugar de alertar por un solo informe.

### Criterios de ejemplo

| Objetivo | Tipo de filtro | Condición de filtro | Valor |
| --- | --- | --- | --- |
| Marcar el servidor como sin conexión cuando el agente deja de informar | En línea | Falso | — |
| Alertar cuando el uso de CPU supera el 90 % | Uso de CPU (en %) | Mayor que | `90` |
| Alertar cuando el disco raíz está lleno en más del 85 % | Uso de disco (en %), **Ruta del disco** `/` | Mayor que | `85` |
| Alertar por cualquier disco lleno en más del 85 %, una alerta por disco | Uso de disco (en %), **Ruta del disco** `*` | Mayor que | `85` |
| Alertar cuando el uso de memoria supera el 80 % | Uso de memoria (en %) | Mayor que | `80` |
| Alertar cuando nginx deja de ejecutarse | Nombre del proceso del servidor | No está en ejecución | `nginx` |

## Solución de problemas

:::details El agente no informa
- Compruebe que el servicio se está ejecutando: `sudo oneuptime-infrastructure-agent status`.
- Lea su registro: `sudo oneuptime-infrastructure-agent logs -n 50`. Una línea `Metrics successfully pushed to OneUptime server` significa que OneUptime comprobó la clave secreta y aceptó un informe. La pestaña **Métricas** del monitor muestra gráficos del servidor en cuanto OneUptime lo ha procesado.
- El agente comprueba la clave secreta al iniciarse y se cierra si OneUptime la rechaza, registrando `Secret key is invalid`. Compare la clave con la de la página **Ajustes** del monitor, en **Restablecer clave secreta del monitor de servidor**. Mientras OneUptime no está disponible, el agente registra `The secret key could not be verified with OneUptime yet` y lo vuelve a intentar.
- Asegúrese de que el servidor puede llegar a su URL de OneUptime por HTTPS y de que ningún cortafuegos bloquea las conexiones salientes.
:::

:::details `sudo` indica que no encuentra el comando
Los paquetes dejan el agente en `/usr/bin`, que está en todas las rutas. Ejecutado con `sudo`, el script de instalación lo coloca en `/usr/local/bin`, que algunos sistemas, como RHEL, dejan fuera de la ruta de sudo: allí el script imprime los comandos con la ruta completa del agente, `sudo /usr/local/bin/oneuptime-infrastructure-agent configure ...`. Antes, el script colocaba el agente en `$HOME/bin`, que con `sudo` es `/root/bin`: ejecute un agente instalado entonces por esa ruta completa, o vuelva a instalarlo. Para instalar el agente en un directorio de la ruta del sistema, pase `-b` al script:

```bash
curl -sSL https://oneuptime.com/docs/static/scripts/infrastructure-agent/install.sh | sudo bash -s -- -b /usr/bin
```
:::

:::details `start` indica que no encuentra la configuración del servicio
`configure` no se ha ejecutado, o `uninstall` eliminó su configuración. Ejecute `configure` con la clave secreta y la URL, y luego `start`.
:::

:::details El monitor nunca pasa a sin conexión cuando el servidor está caído
Solo un criterio **En línea** marca un servidor en silencio como sin conexión. Añada uno con la **Condición de filtro** en **Falso** y elija el estado de monitor que aplica.
:::

:::details Los informes no pasan por el proxy
- Compruebe la URL y el puerto del proxy pasados a `--proxy-url`.
- Asegúrese de que el proxy permite conexiones a su URL de OneUptime.
- Para cambiar el proxy, ejecute `stop` y `uninstall`, luego `configure` con la nueva `--proxy-url`, y `start`.
:::

## Próximos pasos

:::cards
- [Monitor de hosts](/docs/monitor/host-monitor): El monitor para servidores nuevos, basado en métricas de host de OpenTelemetry.
- [Colector OpenTelemetry en el host](/docs/telemetry/host-otel-collector): Enviar métricas y registros de host desde Linux, macOS y Windows.
- [Plantillas de incidentes y alertas](/docs/monitor/incident-alert-templating): Incluir detalles de CPU, memoria, disco y procesos en los títulos de los incidentes.
:::
