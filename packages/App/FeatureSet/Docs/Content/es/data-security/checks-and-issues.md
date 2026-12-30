# Comprobaciones y problemas de Seguridad de datos

Seguridad de datos ejecuta 35 comprobaciones en cada almacén, en nueve grupos. Una comprobación lee lo que se sabe de un almacén (cómo está configurado, qué se encontró en él, quién puede acceder a él, dónde está) y el resultado es que se supera, que falla o que no se puede saber. Una comprobación que falla abre un problema en ese almacén, y el problema se cierra solo en cuanto la comprobación se supera. Esta página enumera cada comprobación, cómo se calculan la gravedad y la puntuación de riesgo de un problema, y qué le pasa a un problema a lo largo de su vida. Eventos de seguridad, Flujos de red y Bóveda de direcciones de seguridad son de OneUptime, que los conserva para tu seguridad: declarados, nunca escaneados ni comprobados (consulta [Almacenes que OneUptime conserva para tu seguridad](/docs/data-security/compliance#almacenes-que-oneuptime-conserva-para-tu-seguridad)).

:::cards
- [Cómo decide una comprobación](#cómo-decide-una-comprobación): Se supera, falla o no se puede saber, y lo grave que es un fallo.
- [Cada comprobación](#cada-comprobación): Las 35, con lo que comprueba cada una y cómo corregirlo.
- [Puntuación de riesgo](#puntuación-de-riesgo): Cómo se ordenan los problemas dentro de una gravedad.
- [Qué le pasa a un problema](#qué-le-pasa-a-un-problema): Abierto, resuelto, aceptado, no es un problema, cómo se resolvió cada uno y las correcciones seguidas hasta producción.
- [El análisis de OneUptime AI](#el-análisis-de-oneuptime-ai): Si un problema es real, lo que pone en riesgo, lo que rompería la corrección y el camino más corto hacia la corrección.
- [Corrígelo desde aquí](#corrígelo-desde-aquí): Cierra una exposición, o activa una protección que falta, con un clic.
- [Problemas con una sola causa](#problemas-con-una-sola-causa): Los problemas que causó un mismo error, agrupados, y su causa corregida una sola vez.
:::

## Cómo decide una comprobación

Cada comprobación lee datos sobre un almacén y responde de una de cuatro formas:

| Respuesta | Qué significa | Qué le pasa al problema |
| --- | --- | --- |
| Se supera | La comprobación no encuentra nada mal. | Un problema abierto o aceptado se resuelve. |
| Falla | La comprobación encuentra el problema y dice en una frase lo que vio: la evidencia del problema. | Se abre un problema, o el que está abierto se actualiza. |
| No se puede saber | No se pudo leer un dato: un permiso que el rol no tiene, una llamada que falló. | No cambia nada: un problema abierto sigue abierto, porque nadie puede concluir que un problema está corregido cuando OneUptime no pudo mirar. |
| No se aplica | El tipo del almacén no tiene ese ajuste. | Un problema abierto se resuelve. |

Un dato que no se puede saber desde donde se leyó tampoco se adivina: si internet llega a un almacén al que se preguntó desde dentro de tu red, o si el usuario anónimo de un clúster puede escribir, algo que solo una escritura diría. Su comprobación no puede saberlo, y esa línea de la **Configuración** del almacén indica **No se puede comprobar**.

### La gravedad depende de los datos

El mismo problema importa más con datos más sensibles. Cada comprobación da una gravedad para cada nivel de sensibilidad, y un problema toma la de su almacén: un bucket público de números de tarjeta tiene gravedad Crítica, y uno de imágenes del sitio web, solo Baja. Un guion significa que no hay ningún problema. La sensibilidad de un almacén viene de sus hallazgos (consulta [Tipos de datos sensibles](/docs/data-security/data-types#sensibilidad)), así que las muestras de contenido hacen que las gravedades sean correctas.

Unas pocas comprobaciones fijan en cambio la gravedad según lo que vieron. **Contiene secretos almacenados** tiene gravedad Alta en cualquier almacén, y Crítica en uno que es público o se comparte con otras cuentas.

## Cada comprobación

La gravedad se da para datos Restringidos, Confidenciales, Internos y Públicos, en ese orden. La página de cada problema muestra la corrección completa para su propio almacén (los pasos en la consola, el comando de la CLI y, cuando corresponde, el Terraform) con el nombre y la región del almacén ya rellenados.

### Exposición

| Comprobación | Se ejecuta en | Qué comprueba | Gravedad | Cómo corregirlo |
| --- | --- | --- | --- | --- |
| Cualquiera en internet puede leerlo (`public-read`) | Almacenamiento de objetos, Data warehouse, Búsqueda | La política, la ACL o las vinculaciones de IAM del almacén permiten a cualquiera leer sus datos sin iniciar sesión. | Crítica / Crítica / Alta / Baja | Quita cada concesión a entidades principales anónimas o a todas las autenticadas. Los archivos que deben ser públicos van en un almacén marcado como **Público por diseño** que no contenga nada más. |
| Cualquiera en internet puede cambiarlo (`public-write`) | Almacenamiento de objetos, Data warehouse, Búsqueda | La política, la ACL o las vinculaciones de IAM del almacén permiten a cualquiera escribir o eliminar sus datos. | Crítica / Crítica / Crítica / Alta | Quita cada concesión de escritura o eliminación a entidades principales anónimas o a todas las autenticadas. |
| El acceso público no está bloqueado (`public-access-not-blocked`) | AWS S3 Bucket | S3 Block Public Access no está activado por completo para el bucket o su cuenta, así que un solo cambio de política puede hacerlo público. | Alta / Media / Baja / — | Activa los cuatro ajustes de Block Public Access del bucket. |
| La base de datos acepta conexiones desde internet (`internet-reachable`) | Base de datos, Data warehouse, Búsqueda, Caché | La base de datos tiene activado un endpoint público o el acceso desde la red pública. | Alta / Alta / Media / Baja | Desactiva el endpoint público, y accede a la base de datos a través de una red privada o un bastión. |
| Su firewall deja entrar a cualquier dirección (`open-to-all-addresses`) | Base de datos, Data warehouse, Búsqueda, Caché | Una regla de firewall o una red autorizada permite 0.0.0.0/0 o todo el rango de direcciones. | Crítica / Crítica / Alta / Media | Sustituye la regla que lo permite todo por las direcciones o redes que necesitan acceso. |
| Cualquiera puede restaurar una instantánea suya (`snapshot-public`) | Base de datos, Instantánea | Una instantánea de la base de datos se comparte públicamente, así que cualquier cuenta en la nube puede restaurar una copia completa. | Crítica / Crítica / Crítica / Alta | Haz privada la instantánea. |
| Una instantánea suya se comparte con otras cuentas (`snapshot-shared-externally`) | Base de datos, Instantánea | Una instantánea de la base de datos se comparte con cuentas ajenas a las que tienes conectadas. | Alta / Alta / Media / Baja | Deja de compartir la instantánea con las cuentas que no deberían tenerla. |
| Cuentas ajenas a tu organización pueden acceder a él (`shared-with-external-accounts`) | Todos los almacenes salvo la telemetría | La política del almacén concede acceso a cuentas, inquilinos o proyectos que no están conectados a OneUptime. | Alta / Alta / Media / Baja | Revisa cada entidad principal externa y quita las que no necesitan acceso. |
| Cualquiera que llegue a él puede leerlo sin credenciales (`readable-without-credentials`) | Búsqueda | Respondió a OneUptime sin credenciales: quien pueda llegar a su dirección puede leer sus datos, y cambiarlos si no tiene ningún control de acceso. | Crítica / Alta / Media / Baja | Activa la seguridad del clúster, quita todos los roles a su usuario anónimo y da a cada aplicación su propio usuario de solo lectura. Un clúster que acepta escrituras sin credenciales es Crítica con datos Restringidos y Confidenciales, y Alta con cualquier otro. |

### Cifrado

| Comprobación | Se ejecuta en | Qué comprueba | Gravedad | Cómo corregirlo |
| --- | --- | --- | --- | --- |
| Sus datos no están cifrados en reposo (`not-encrypted-at-rest`) | Todos los almacenes salvo la telemetría | El cifrado del almacenamiento está desactivado. | Alta / Media / Baja / — | Activa el cifrado en reposo. Una instancia de RDS no se puede cifrar en el sitio: restaura una copia cifrada de su instantánea. |
| Los datos restringidos no están bajo tu propia clave (`no-customer-managed-key`) | Todos los almacenes salvo la telemetría | El almacén contiene datos restringidos pero está cifrado con la clave predeterminada del proveedor, no con una gestionada por el cliente. | Media / — / — / — | Cifra el almacén con una clave que gestiones en tu servicio de claves. |
| Se permiten conexiones sin cifrar (`encryption-in-transit-not-enforced`) | Todos los almacenes salvo la telemetría | El almacén acepta conexiones que no usan TLS. | Alta / Media / Baja / — | Exige TLS en cada conexión. En S3, deniega cada solicitud en la que `aws:SecureTransport` sea false. |
| Acepta TLS anterior a 1.2 (`weak-tls`) | Todos los almacenes salvo la telemetría | La versión mínima de TLS es 1.0 o 1.1. | Media / Media / Baja / — | Fija la versión mínima de TLS en 1.2 o posterior. |

### Recuperación

| Comprobación | Se ejecuta en | Qué comprueba | Gravedad | Cómo corregirlo |
| --- | --- | --- | --- | --- |
| No tiene copias de seguridad, o las conserva menos de 7 días (`no-backups`) | Base de datos, Data warehouse | Las copias de seguridad automáticas están desactivadas, o se conservan menos de 7 días. | Alta / Media / Baja / — | Activa las copias de seguridad automáticas y consérvalas al menos 7 días. |
| La recuperación a un momento dado está desactivada (`no-point-in-time-recovery`) | AWS DynamoDB Table, Azure Cosmos DB Account | La tabla o la base de datos no se puede restaurar a un momento anterior a un error. | Media / Baja / — / — | Activa la recuperación a un momento dado. |
| Se puede eliminar en un solo paso (`deletion-protection-off`) | Base de datos, Data warehouse | La protección contra la eliminación está desactivada. | Media / Baja / — / — | Activa la protección contra la eliminación. |
| Los archivos eliminados o sobrescritos no se pueden recuperar (`deleted-data-not-recoverable`) | Almacenamiento de objetos | El control de versiones y la eliminación temporal están desactivados. | Media / Baja / — / — | Activa el control de versiones o la eliminación temporal. |

### Visibilidad

| Comprobación | Se ejecuta en | Qué comprueba | Gravedad | Cómo corregirlo |
| --- | --- | --- | --- | --- |
| Nadie sabría quién lo leyó (`access-not-logged`) | Todos los almacenes salvo la telemetría | Las lecturas del almacén no se registran: no hay registros de acceso ni registros de auditoría de acceso a datos. | Alta / Media / Baja / — | Activa el registro de acceso o de auditoría para las lecturas: los registros de acceso al servidor de S3 o los eventos de datos de CloudTrail, los registros de diagnóstico StorageRead de Azure, los registros de auditoría Data Access de Cloud Storage. |

### Acceso

| Comprobación | Se ejecuta en | Qué comprueba | Gravedad | Cómo corregirlo |
| --- | --- | --- | --- | --- |
| Cualquiera con la clave de la cuenta puede leerlo todo (`shared-key-access`) | Azure Storage Account | La cuenta de almacenamiento permite el acceso con clave compartida, que omite Microsoft Entra ID y no deja un registro de auditoría por persona. | Media / Baja / — / — | Pasa las aplicaciones a Microsoft Entra ID y después desactiva el acceso con clave de la cuenta de almacenamiento. |
| Los objetos pueden llevar sus propias reglas de acceso (`object-acls-enabled`) | AWS S3 Bucket, Google Cloud Storage Bucket | Las ACL de objetos están activadas, así que un objeto puede hacerse público mientras el bucket parece privado. | Baja / Baja / — / — | En S3, pon Object Ownership en Bucket owner enforced. En Cloud Storage, activa el acceso uniforme a nivel de bucket. |
| Más de 25 identidades pueden leer datos restringidos (`many-readers`) | Todos los almacenes salvo la telemetría | Más identidades de las que la mayoría de los equipos pueden revisar tienen acceso de lectura al almacén. | Media / — / — / — | Abre la página **Quién puede acceder** del almacén y quita el acceso que no se usa o es más amplio de lo necesario. |
| Identidades sin usar en 90 días todavía pueden acceder a él (`unused-access`) | Todos los almacenes salvo la telemetría | Roles y usuarios que no se han usado en 90 días todavía tienen acceso a los datos sensibles del almacén. | Media / Baja / — / — | Abre la página **Quién puede acceder** del almacén, donde aparecen marcados como **Sin usar en 90 días**, y quita el acceso que cada uno ya no necesita. |

### Higiene de los datos

| Comprobación | Se ejecuta en | Qué comprueba | Gravedad | Cómo corregirlo |
| --- | --- | --- | --- | --- |
| Contiene secretos almacenados (`secrets-stored`) | Todos los almacenes salvo la telemetría | Se encontraron contraseñas, claves de API, tokens o claves privadas en los datos del almacén. | Alta / Alta / Alta / Alta | Rota cada secreto encontrado, como si se hubiera filtrado. Mueve los secretos a un gestor de secretos y elimínalos del almacén. |
| Se guardan códigos de seguridad de tarjetas (`card-security-codes-stored`) | Todos los almacenes salvo la telemetría | Se encontraron códigos CVV o CVC. PCI DSS prohíbe conservarlos después de autorizar un pago, cifrados o no. | Crítica / Crítica / Crítica / Crítica | Detén el código que los escribe, elimina los códigos guardados y comprueba que no quede ninguno en las copias de seguridad. |
| Los números de tarjeta se guardan legibles (`card-numbers-readable`) | Todos los almacenes salvo la telemetría | Se encontraron números de tarjeta completos en forma legible. PCI DSS exige que sean ilegibles dondequiera que se guarden. | Alta / Alta / Alta / Alta | Tokeniza los números de tarjeta con tu proveedor de pagos, o cífralos a nivel de campo, y elimina las copias legibles. |
| Las contraseñas se guardan en texto plano (`plaintext-passwords`) | Todos los almacenes salvo la telemetría | Un campo de contraseña contiene valores que no son hashes de contraseña (bcrypt, argon2, scrypt o PBKDF2). | Crítica / Crítica / Crítica / Crítica | Aplica hash a las contraseñas con bcrypt, scrypt o argon2, migra las guardadas y haz que cada cuenta restablezca su contraseña. |
| Se copiaron datos de producción en un almacén que no es de producción (`production-data-in-non-production`) | Todos los almacenes salvo la telemetría | Los valores encontrados en un almacén de producción también se encontraron aquí, en un almacén de desarrollo, pruebas o staging. | Alta / Media / — / — | Sustituye la copia por datos enmascarados o sintéticos, y elimina los datos reales del almacén que no es de producción. |
| Datos sensibles que nadie ha usado en 90 días (`stale-sensitive-data`) | Todos los almacenes salvo la telemetría | El almacén contiene datos sensibles y no se ha visto a ningún servicio usarlo en 90 días. | Media / Baja / — / — | Confirma que los datos ya no se necesitan, y después archívalos con una fecha de retención, o elimínalos. |
| Una columna nueva contiene datos personales (`new-personal-data-column`) | Todos los almacenes salvo la telemetría | Una columna añadida en los últimos 14 días tiene un nombre que indica que contiene datos personales. | Alta / Alta / Media / Media | Confirma que la columna debería contener estos datos y registra por qué. Si no debería, elimínala o deja de escribir en ella. |
| Este almacén sensible no tiene propietario (`no-owner`) | Todos los almacenes | El almacén contiene datos sensibles y no tiene propietario. | Media / Baja / — / — | Añade un propietario en la página **Propietarios** del almacén, o una regla del propietario que coincida con sus etiquetas. |

Las trazas de tus servicios dicen si un almacén se sigue usando: la última llamada a él que muestran es la **Última actividad** en la **Vista general** del almacén. `stale-sensitive-data` no puede saberlo cuando nunca se ha visto a un servicio llamar al almacén, ni para ningún almacén cuando tus trazas llevan una semana sin mostrar una llamada a una base de datos o a un host externo.

### Telemetría

| Comprobación | Se ejecuta en | Qué comprueba | Gravedad | Cómo corregirlo |
| --- | --- | --- | --- | --- |
| Los datos sensibles están llegando a tu telemetría (`sensitive-data-in-telemetry`) | Telemetría | Los registros, trazas, métricas, excepciones, reproducciones o conversaciones de IA llevan datos sensibles que ninguna regla enmascara en la ingesta. | Alta / Media / Baja / — | Pulsa **Depurar** en cada hallazgo para enmascarar los datos en la ingesta, y después corrige el código que los escribe. |
| Los secretos están llegando a tu telemetría (`secrets-in-telemetry`) | Telemetría | Aparecen contraseñas, claves de API o tokens en registros, trazas, métricas, excepciones o conversaciones de IA. | Crítica / Crítica / Crítica / Crítica | Rota primero el secreto, después pulsa **Depurar** y corrige el código que lo escribe. |

### Residencia

| Comprobación | Se ejecuta en | Qué comprueba | Gravedad | Cómo corregirlo |
| --- | --- | --- | --- | --- |
| Los datos se guardan fuera de las regiones en las que pueden estar (`residency-violation`) | Todos los almacenes salvo la telemetría | La región del almacén, o una región a la que se replican sus datos, incumple una regla de residencia. | Alta / Alta / Media / — | Mueve los datos a una región permitida, o deja de copiarlos a la otra. Si la transferencia es legal, acepta el problema y registra por qué. |

### IA

| Comprobación | Se ejecuta en | Qué comprueba | Gravedad | Cómo corregirlo |
| --- | --- | --- | --- | --- |
| Se están enviando datos sensibles a un proveedor de IA (`sensitive-data-to-ai`) | Conversaciones de IA | Las conversaciones de IA registradas en OneUptime llevan datos sensibles a un proveedor de modelos. | Crítica / Alta / Baja / — | Oculta los valores sensibles antes de enviar los prompts, o envía estas llamadas a un modelo que alojes tú. |
| Hay datos restringidos en un almacén usado para IA (`sensitive-data-in-ai-store`) | Todos los almacenes salvo la telemetría | Un almacén etiquetado como datos de entrenamiento o de recuperación para IA contiene datos restringidos. | Alta / Media / — / — | Quita o enmascara los datos restringidos antes de usarlos para entrenar o fundamentar un modelo. |

## Puntuación de riesgo

La gravedad dice lo grave que es un problema. La puntuación de riesgo, de 0 a 100, ordena los problemas de una misma gravedad según lo que agrava el mismo problema:

```text
risk = severity + 10 × exposure + 6 × volume + 5 × activity + 4 × production, at most 100
```

| Factor | Puntos |
| --- | --- |
| Gravedad | 75 para Crítica, 50 para Alta, 25 para Media, 0 para Baja |
| Exposición | 10 para Público, 8 para Otras cuentas, 6 para Accesible desde internet, 3 para Desconocido, Aún sin comprobar o No se puede comprobar, 0 para Privado |
| Volumen | Hasta 6, según los registros sensibles estimados del almacén en escala logarítmica: 1 para 10 registros, 3 para 1.000, 5 para un millón, 6 para diez millones o más |
| Actividad | 5 cuando Operaciones de seguridad vio detecciones en el almacén en la última semana |
| Producción | 4 para un almacén en producción |

Los extras suman como máximo 25 puntos, así que un problema nunca puntúa por debajo de un problema de una gravedad inferior. Un bucket público de producción con un millón de registros de datos restringidos puntúa 75 + 10 + 5 + 4 = 94 en un problema crítico. Cada problema enumera los factores que sumaron a su puntuación, con sus puntos, y el almacén muestra la puntuación de su peor problema abierto.

El entorno de un almacén (Producción, Staging, Desarrollo, Pruebas o Desconocido) viene de sus etiquetas (`env`, `environment`, `stage`, `tier` y similares) o, si no tiene ninguna, de las palabras de su nombre, como `prod`, `staging`, `dev` o `qa`. Fíjalo en el almacén cuando ninguna de las dos lo indique.

## Qué le pasa a un problema

```mermaid title="La vida de un problema"
stateDiagram-v2
    state "Abierto" as Open
    state "Aceptado" as Accepted
    state "Resuelto" as Resolved
    state "No es un problema" as NotAnIssue
    [*] --> Open: Falla una<br/>comprobación
    Open --> Resolved: La comprobación<br/>se supera
    Open --> Accepted: Alguien acepta<br/>el riesgo
    Open --> NotAnIssue: Alguien dice que<br/>no es un problema
    Accepted --> Open: La aceptación<br/>caduca
    Accepted --> Resolved: La comprobación<br/>se supera
    Resolved --> Open: La comprobación<br/>vuelve a fallar
```

OneUptime abre, actualiza y resuelve problemas a medida que se ejecutan las comprobaciones. Lo que una persona hace con un problema es decidir qué pasa después:

| Estado | Cómo llega ahí | Qué sigue |
| --- | --- | --- |
| **Abierto** | Su comprobación falla ahora en el almacén. | Cuenta en la Vista general, en el resumen del almacén y en el cumplimiento, hasta que la comprobación se supera. |
| **Resuelto** | Su comprobación se superó en una ejecución posterior, ya no se aplica o se desactivó, o se archivó su almacén. Una persona también puede elegir **Marcar como resuelto**: el almacén se vuelve a comprobar al momento. | Indica cómo se resolvió (más abajo). Se vuelve a abrir si la comprobación vuelve a fallar, y el problema cuenta cuántas veces se reabrió. |
| **Aceptado** | Una persona eligió **Aceptar el riesgo**, con un **Motivo** y una fecha en **Aceptado hasta**, como máximo a un año. | Sigue cerrado hasta esa fecha, y después se vuelve a abrir si la comprobación sigue fallando. Acéptalo de nuevo entonces si el motivo sigue siendo válido. |
| **No es un problema** | Una persona eligió **No es un problema** y dijo por qué en **Motivo**: el hallazgo era erróneo. | Sigue cerrado, aunque la comprobación falle, y conserva el motivo. **Reabrir** lo devuelve a Abierto. |

Los Miembros de seguridad, los Administradores de seguridad, los Administradores del proyecto y los Propietarios del proyecto pueden cambiar el estado de un problema y usar **Asignar** para dárselo a una persona o a un equipo. Cada cambio se escribe en la **Cronología** del problema: cuándo se abrió, cada cambio de gravedad, cada cambio de estado y quién lo hizo, las nuevas comprobaciones solicitadas y lo que hicieron las integraciones.

Un problema que se vuelve a abrir conserva su historial. Los riesgos aceptados se revisan cada día, así que uno caduca a tiempo aunque no se haya escaneado nada.

### Cómo se resolvió

Un problema resuelto indica cómo se resolvió, arriba en su página y en la lista de problemas, que puede filtrarse por ello en **Resolución**:

| Resolución | Qué significa |
| --- | --- |
| **Corregido en el código** | Se entregó la pull request de una corrección de código, y la nueva versión del servicio ya no escribe los datos. El problema indica cuál y cuándo: «Corregido en la pull request #482, desplegado en la versión 2.4.1, verificado». |
| **Corregido en el código de infraestructura** | Se fusionó una pull request al Terraform, CloudFormation o Bicep que declara el almacén, y el almacén superó su comprobación una vez aplicado el cambio. |
| **Corregido desde aquí** | Una acción de respuesta ([Corrígelo desde aquí](#corrígelo-desde-aquí)) cambió el almacén, y su comprobación se superó después. |
| **Contenido en la ingesta** | Una regla de depuración oculta cada hallazgo de un problema de telemetría antes de que se guarde. Esto no es una corrección: el código sigue escribiendo los datos, en stdout y en cualquier otro lugar al que el servicio envía su telemetría. El problema lo indica en ámbar, con lo que la regla cambió en la última semana, y ofrece **Corregir el código**. |
| **Comprobación superada** | Su comprobación se supera sin que OneUptime haya hecho ningún cambio. |
| **Resuelto por una persona** | Alguien eligió **Marcar como resuelto**. El almacén se vuelve a comprobar al momento, y el problema se vuelve a abrir si su comprobación sigue fallando. |
| **Ya no se comprueba** | Su comprobación se desactivó o ya no se aplica al almacén. |
| **Almacén archivado** | Su almacén ya no está en su origen. |

La Vista general cuenta por separado los problemas corregidos donde se originan y las fugas que solo se contuvieron en la ingesta, y **En tu telemetría** mantiene a la vista un hallazgo contenido, marcado como **Depurado**, hasta que el código deja de escribirlo.

### Correcciones seguidas hasta producción

Una pull request que OneUptime AI abrió para un problema (**Corregir con IA**, o una sola pull request para un [grupo de problemas](#problemas-con-una-sola-causa)) todavía no ha corregido nada cuando se fusiona. OneUptime la sigue hasta que producción lo demuestra:

- **Una fuga en el código.** OneUptime espera un despliegue registrado del servicio que contenga la fusión y luego vigila su nueva versión. Donde una regla de depuración oculta los datos, la regla no debe cambiar ningún valor en esa versión; donde ninguna regla lo hace, ninguna entrada de esa versión puede contener los datos en los lugares donde se encontraron. Además, la nueva versión debe ejecutarse un día y enviar al menos tantos registros o spans como envió la anterior en la hora en que se vio la fuga por última vez. Entonces el problema queda **Corregido en el código**. Un solo valor cambiado, o una sola entrada que todavía contiene los datos, significa que la corrección no detuvo la fuga, y de una versión que envía demasiado poco en una semana no se puede saber nada. Los despliegues se relacionan por su commit: regístralos con `oneuptime deploy` o envía `vcs.ref.head.revision` (consulta [Despliegues y cambios](/docs/telemetry/change-events)).
- **Una fuga en métricas o reproducciones de sesiones.** Se demuestra igual, por la versión que escribió cada registro: los puntos de datos de una métrica la nombran entre sus atributos, los registros y spans del navegador de una aplicación RUM por la versión para la que se subieron sus source maps, y sus sesiones por la versión de la app que envía el grabador de sesiones. Los datos de una métrica que una regla de pipeline elimina, o cuyos puntos descarta, no dejan nada que leer, así que esa fuga no se puede juzgar; una regla **Ocultar atributo** deja su reemplazo para leer.
- **La configuración de un almacén.** Cuando la pull request se fusiona, sus almacenes se vuelven a leer al momento. Cada problema cuya comprobación se supera después queda **Corregido en el código de infraestructura**. Si un almacén sigue sin superar su comprobación al volver a leerse un día después de la fusión, la corrección quedó **fusionada, sin aplicar**: los propietarios del almacén y la persona que pidió la pull request reciben un correo, una sola vez, y las cronologías del problema y del almacén lo indican. Lo que suele faltar es un apply.
- **La regla de depuración se conserva.** Tras una corrección de código verificada, la regla de depuración que contuvo la fuga se queda, así que una regresión se oculta en cuanto llega. El problema indica que la regla no ha cambiado nada desde la corrección y ofrece **Eliminar regla**.
- **Una regresión.** Una corrección verificada se sigue vigilando después: cuando una regla conservada vuelve a cambiar valores, o el escaneo vuelve a encontrar los datos, el problema se vuelve a abrir e indica qué versión los trajo de vuelta. Sigue abierto hasta que se corrige de nuevo, incluso mientras una regla oculta los datos.

Cada paso aparece en la **Cronología** del problema y en la del almacén, y Resultados de IA cuenta las correcciones verificadas por tipo (consulta [Cómo le va a OneUptime AI](/docs/ai/ai-sre#cómo-le-va-a-oneuptime-ai)).

### Vincular tu propia pull request

Una corrección que escribiste tú se sigue igual. En la página del problema, **Vincular pull request** toma la dirección de una pull request en un repositorio conectado en **Código** (en GitHub, GitLab, Forgejo o Gitea), y el problema la lista en **Pull requests vinculadas**, indicando si se fusionó. OneUptime la sigue hasta su fusión, el despliegue que la publica y la prueba de producción, como arriba, y el problema se resuelve nombrándola. Cada paso aparece en la **Cronología** del problema. Una pull request cerrada sin fusionar ya no se sigue, y quitarla del problema deja de seguirla. Cualquiera que tenga el problema abierto ve una pull request vinculada o quitada, su fusión, su despliegue y la prueba de producción a medida que ocurren, sin recargar, si puede leer las pull requests vinculadas del problema.

Quien puede cambiar el problema puede vincular una, en un repositorio que pueda leer en **Código**. Un problema admite hasta 10. Una dirección que no es de ninguna pull request, un repositorio que no está conectado o que no puede leer, una pull request cerrada sin fusionar o ya vinculada, y un problema cuyo riesgo se aceptó o que no es un problema se rechazan, cada uno diciendo por qué.

## El análisis de OneUptime AI

Mientras **Trabajar en los problemas nuevos** esté activado en **Seguridad de datos → IA**, OneUptime AI analiza por su cuenta cada problema nuevo o reabierto de gravedad Crítica o Alta, antes de que nadie lo abra; tus reglas de IA de Seguridad de datos pueden elegir otros problemas. Cualquier problema se puede analizar desde su página con **Analizar el problema**. El análisis abre la **Vista general** del problema, bajo **Análisis de OneUptime AI**, y responde a partir de lo que Seguridad de datos sabe:

- si es real: **Real**, **Probablemente intencionado**, **Probablemente un hallazgo erróneo** o **No se puede determinar**, y por qué;
- lo que pone en riesgo: los datos y aproximadamente cuántos registros, quién puede llegar a ellos, sus copias en otros almacenes y los casos de seguridad sobre ellos;
- lo que rompería la corrección: los servicios vistos usando el almacén, las identidades que usaron su acceso en los últimos 90 días y los permisos que la corrección elimina y que algo sigue usando;
- el camino más corto hacia la corrección: lo que lo contiene ahora, el código que declara el almacén y quién debería hacerlo.

Cada línea nombra los hechos en los que se basa, listados debajo con un botón como **Mostrar los 3 hechos en los que se basa**. Una línea que no se basa en ningún hecho se descarta, un veredicto cuyo motivo no se basa en ninguno es **No se puede determinar**, y un almacén de datos restringidos nunca es **Probablemente intencionado** por la sola palabra de OneUptime AI. Una línea que se basa en algo que no puedes leer, como quién puede llegar al almacén, se te oculta, y lo dice.

OneUptime AI nunca cambia el problema: su estado y su gravedad quedan en manos de su comprobación y de ti. Para **Probablemente intencionado** ofrece **Aceptar el riesgo** con el motivo redactado, y **Público por diseño** para un almacén público; para **Probablemente un hallazgo erróneo**, **No es un problema** con el motivo redactado. Nada cambia hasta que elijas.

El análisis se guarda en el problema, con una entrada en su **Cronología** cada vez que se escribe, en el idioma que eligió la mayoría de los miembros de tu proyecto (**Analizar de nuevo** lo escribe en el tuyo). Solo se vuelve a escribir cuando cambió aquello en lo que se basa, así que abrir el problema no pregunta nada a OneUptime AI; **Analizar de nuevo** pregunta de todos modos. **Problemas** filtra y muestra los problemas por **Veredicto de OneUptime AI**. Lo que envía, y lo que nunca envía, está en [OneUptime AI en Seguridad de datos](/docs/data-security/ai). Con la IA desactivada, no hay análisis.

## Corrígelo desde aquí

Un problema abierto que corrige un solo cambio en los ajustes de un almacén (un bucket público, una instantánea compartida, un bucket cuyos archivos eliminados no se pueden recuperar) se puede corregir desde su página. Encima de los pasos en la consola, **Corrígelo desde aquí** ofrece el cambio que lo corrige:

| El problema | Su almacén | El botón | Qué cambia |
| --- | --- | --- | --- |
| `public-read`, `public-write` o `public-access-not-blocked` | Un bucket de S3, una cuenta de almacenamiento de Azure o un bucket de Cloud Storage | **Bloquear el acceso público** | Activa los cuatro ajustes de Block Public Access del bucket, desactiva el acceso anónimo a blobs de la cuenta de almacenamiento, o impone la prevención del acceso público del bucket |
| `snapshot-public` o `snapshot-shared-externally` | Una instantánea de RDS, una base de datos RDS, o un clúster de Aurora o DocumentDB | **Revocar el uso compartido** | Deja de compartir la instantánea, o cada instantánea manual compartida de la base de datos, con todo el mundo y con las cuentas ajenas a las que conectaste |
| `deleted-data-not-recoverable` | Un bucket de S3 o un bucket de Cloud Storage | **Activar el control de versiones** | Guarda la versión anterior de cada objeto que se sobrescribe o se elimina, hasta que una regla de ciclo de vida la quita |
| `deleted-data-not-recoverable` | Una cuenta de almacenamiento de Azure | **Activar la eliminación temporal** | Guarda los blobs y contenedores eliminados durante 14 días, para que se puedan restaurar |
| `object-acls-enabled` | Un bucket de S3 | **Desactivar las ACL de objetos** | Pone Object Ownership en Bucket owner enforced, así que solo la política del bucket decide quién lo lee |
| `object-acls-enabled` | Un bucket de Cloud Storage | **Activar el acceso uniforme** | Activa el acceso uniforme a nivel de bucket, así que solo la política de IAM del bucket decide quién lo lee |
| `encryption-in-transit-not-enforced` o `weak-tls` | Una cuenta de almacenamiento de Azure | **Exigir transferencia segura** | Activa la transferencia segura y fija la versión mínima de TLS en 1.2, así que la cuenta solo acepta HTTPS con TLS 1.2 o posterior |
| `no-point-in-time-recovery` | Una tabla de DynamoDB | **Activar la recuperación a un momento dado** | Permite restaurar la tabla a cualquier segundo de los últimos 35 días |

Primero pregunta, y dice qué cambia, qué deja de funcionar y qué cuesta. Cambia los ajustes del almacén, nunca sus datos, y no cambia nada que ya esté como debe. Un almacén marcado como **Público por diseño** nunca se bloquea.

Actúa a través de la conexión a la nube del almacén, así que la conexión necesita **Respuesta de seguridad de datos** activada y su comando de configuración ejecutado de nuevo (consulta [Configurar Seguridad de datos](/docs/data-security/setup#dejar-que-seguridad-de-datos-cierre-una-exposición)). Hasta entonces, el panel dice qué hay que activar. El almacén se vuelve a comprobar justo después, y el problema se resuelve solo en cuanto su comprobación se supera. La **Cronología** del problema y la **Cronología** del almacén dicen qué se hizo y quién lo hizo.

## Problemas con una sola causa

Un módulo de Terraform que desactiva los registros de acceso crea cuarenta buckets con cuarenta problemas. Seguridad de datos reúne los problemas que causó un mismo error, para que su causa se corrija una sola vez.

**Agrupar por causa** en **Problemas** muestra cada grupo encima de la lista: «40 problemas, una sola causa: el módulo static-site», lo que encuentra su comprobación, cuántos están corregidos y cuántos quedan. Sus almacenes de datos se despliegan debajo, cada uno con un enlace a su problema, y los filtros de la lista los reducen igual que reducen las filas. Los problemas sin grupo aparecen debajo de los grupos. La agrupación se activa en cuanto un grupo tiene cinco problemas, y tu navegador recuerda tu elección.

Los hechos forman un grupo, nunca OneUptime AI. Los problemas de una misma comprobación, en almacenes de datos de una misma nube, forman un grupo cuando sus almacenes comparten uno de estos hechos, del más fuerte al más débil:

| Hecho | Dónde se lee |
| --- | --- |
| El código que los declara | Un archivo de un repositorio conectado con el nombre del módulo o la pila que nombran sus etiquetas |
| Su pila | La etiqueta propia de la pila de CloudFormation, o una etiqueta que nombra una pila |
| Una etiqueta | Una etiqueta que nombra el módulo, la pila o el componente que los creó, como `module` o `component` |
| Quién los creó | La identidad que los creó según el registro de cambios de la nube, para los almacenes cuyas etiquetas no nombran nada de lo que los creó |
| Un patrón de nombre | Una parte de sus nombres que pocos otros almacenes tienen, como `static-site-*` |

Un grupo tiene al menos dos problemas, un problema está como mucho en un grupo, y un problema sigue en su grupo mientras su almacén de datos comparta el hecho del grupo. Una parte del nombre que muchos de tus almacenes en la misma nube tienen en común, como el nombre de tu empresa, no forma ningún grupo. Mientras **Trabajar en los problemas nuevos** esté activado en **Seguridad de datos → IA**, OneUptime AI nombra cada grupo a partir de sus hechos, como «el módulo static-site desactiva los registros de acceso», y un nombre que dice algo que sus hechos no dicen no se conserva. Si no, un grupo lleva el nombre de su hecho.

**Corregir la causa** en un grupo dice qué cambia, qué deja fuera y por qué, antes de que cambie nada:

- **Una sola pull request**, para los almacenes de datos declarados como código: OneUptime AI cambia el módulo o el archivo que los declara, en el repositorio que confirmes, en vez de cada almacén. La pull request enumera cada almacén y cada problema que corrige, y aparece en **Código** y en la **Cronología** de cada problema. Requiere lo mismo que **Corregir con IA**: permiso para cambiar problemas de seguridad de datos y un repositorio en el que OneUptime AI pueda trabajar.
- **Una sola aprobación**, para los almacenes de datos creados en la consola: en cada uno, el cambio que hace [Corrígelo desde aquí](#corrígelo-desde-aquí) para su tipo de almacén, mediante su conexión a la nube. Los cambios se listan tipo por tipo, cada uno con lo que cambia, lo que deja de funcionar y lo que cuesta, como lo dice Corrígelo desde aquí (una instantánea compartida deja de compartirse, mientras que una base de datos deja de compartir cada una de sus instantáneas manuales), y una sola aprobación los hace todos. Requiere permiso para editar almacenes de datos.
- **Excluidos**: un almacén marcado como **Público por diseño** nunca se bloquea. Un almacén cuyo análisis dice que la corrección quitaría un acceso que algo todavía usa espera a que marques **Corregirlo de todos modos**. Un almacén que ninguna conexión a la nube deja cambiar a Seguridad de datos se deja a su consola, con el motivo.

Cuando un grupo tiene los dos tipos de almacén, una sola pulsación hace ambas partes, y cualquiera de ellas se puede dejar fuera. Cada problema se resuelve solo en cuanto su comprobación se supera, y el grupo dice cuántos quedan hasta que no queda ninguno. Un grupo con todos sus problemas corregidos sigue en la lista durante siete días.

Una corrección que OneUptime AI hizo para un grupo queda probada en cuanto cada problema que corrigió se cerró por esa corrección: en una pull request, cada problema que lista resuelto como **Corregido en el código de infraestructura** por ella; en la aprobación única, cada problema cuyo almacén cambió resuelto como **Corregido desde aquí**, por el cambio que hizo. Un problema aceptado, marcado como que no es un problema, resuelto por una persona o eliminado no prueba nada, y no se espera a un almacén que la aprobación dejó fuera, o que encontró ya como debía estar. [Resultados de IA](/docs/ai/ai-sre#cómo-le-va-a-oneuptime-ai) cuenta una corrección probada entre los cambios que funcionaron.

OneUptime AI propone la corrección de cada grupo como dicen tus reglas de IA de Seguridad de datos: sin reglas, la pull request te espera en **Seguridad de datos → IA**, y una regla cuya **Corrección** es **Sin preguntar** la abre por sí sola. Un cambio mediante las conexiones a la nube siempre te espera. Cada problema abierto al que se refiere una propuesta lo dice en su **Cronología** cuando OneUptime AI propone la corrección del grupo, y otra vez cuando alguien la descarta o caduca. Una propuesta más reciente que reemplaza a otra que aún espera solo avisa a los problemas a los que la anterior no avisó, y un grupo de más de 200 problemas abiertos no dice nada. En un caso de Seguridad de datos, el paso **Fix the code with AI** de un playbook pide la pull request del grupo del caso, y una pull request propia para cada problema del caso que no está en ningún grupo. Un problema de un grupo lo dice en **Análisis de OneUptime AI**, con **Corregir la causa**.

Quien tiene la lectura de los problemas de seguridad de datos limitada por etiquetas ve cada grupo reducido a los almacenes de datos que puede leer: sus cifras cuentan solo los problemas de esos almacenes, y se llama por su hecho tal como lo dan esos almacenes, nunca por el nombre que le dio OneUptime AI, que puede hablar de almacenes que no puede leer. Un grupo del que solo puede leer un problema no se muestra, y ese problema sigue en su lista. **Corregir la causa** cambia cada almacén que hizo la causa, así que requiere leer los problemas de seguridad de datos de todo el proyecto: ve lo que haría, y por qué no puede hacerlo.

## Dónde se encontraron los datos de un problema de telemetría

Un problema de telemetría - **Hay datos sensibles llegando a tu telemetría** o **Hay secretos llegando a tu telemetría** - nombra en su evidencia cada tipo de dato que ninguna regla de depuración enmascara, por ejemplo "2 kinds of sensitive data are not scrubbed: IP address, Ireland PPS number." Su página muestra dónde está cada uno, en **Dónde se encontró**:

- **Qué y dónde.** Cada tipo de dato con su sensibilidad, y el lugar de la telemetría donde está: un atributo como `attributes.user.pps`, el cuerpo de una línea de registro, el mensaje de una excepción, un prompt. Debajo, cuántos de los valores muestreados coincidieron, cuándo lo vio un escaneo por última vez y sus muestras enmascaradas. El servicio, o la aplicación RUM, enlaza a sus registros, trazas, métricas, excepciones o reproducciones de sesiones.
- **Las entradas en las que se vieron los datos.** **Mostrar las entradas en las que se vieron** muestra justo las entradas en las que el último escaneo encontró los datos - cada escaneo guarda hasta 10 con el hallazgo - o, para un hallazgo de antes de que los escaneos las guardaran, las entradas escritas en la hora que leyó ese escaneo. Cada una muestra su línea - una línea de registro, el atributo de un span, el mensaje de una excepción, un prompt - recortada alrededor de los datos, que aparecen resaltados, con cada valor sensible enmascarado como las muestras de un hallazgo, y dice qué es la entrada (una línea de registro y su gravedad, un span y su nombre, una excepción y su tipo, una llamada a IA, una sesión, el punto de datos de una métrica y su métrica), cuándo se escribió y qué servicio la envió. Cada una se abre donde OneUptime ya la muestra: **Abrir traza** centra la vista de la traza en el span, **Abrir en Registros** abre esa misma línea en el explorador de registros, encima de las líneas de su span en los minutos de alrededor, **Abrir excepción** muestra el grupo de la excepción, **Abrir la reproducción de la sesión** reproduce la sesión y **Abrir en Métricas** abre el explorador de métricas en la métrica del punto, agrupada por el atributo bajo el que están los datos. Se muestran las tres primeras entradas, el resto está a un clic, y el primer hallazgo muestra sus entradas al abrir la página. Cuando la retención de la telemetría ya no las guarda, el hallazgo lo dice y muestra sus muestras enmascaradas en su lugar.
- **Depurar.** Junto a cada hallazgo aún sin enmascarar, **Depurar** crea la regla que lo enmascara en la ingesta (consulta [Depurar](/docs/data-security/telemetry#depurar)). Donde ninguna regla puede hacerlo, como en el nombre de una métrica o en el usuario, los rasgos y los atributos de una sesión, dice por qué en su lugar. En el nombre de una métrica, **Descartar esta métrica** puede dejar de almacenar esas métricas hasta que se corrija el código (consulta [Descartar esta métrica](/docs/data-security/telemetry#descartar-esta-métrica)). Un hallazgo ya depurado sigue en la lista, marcado como **Depurado** (**Descartado** en el nombre de una métrica), para que veas lo que queda. El problema se resuelve solo en cuanto todos sus hallazgos están depurados y el almacén se vuelve a comprobar.

**Seguridad de datos > En tu telemetría** enumera los hallazgos de la telemetría de cada servicio, empezando por los que ninguna regla enmascara. En cada fila, **Mostrar entradas** abre esas mismas entradas junto a la lista, con **Depurar** debajo, para quien puede leer muestras enmascaradas.

La lista contiene los hallazgos que cuenta la comprobación: los de confianza al menos media que coincidieron con un valor o que confirmó una persona, vistos en los últimos 30 días y no marcados como no sensibles. Aquí nunca se muestra un valor completo: abre la entrada para verlo, lo que requiere el mismo permiso que leer esa telemetría en cualquier otro lugar. Así, las entradas se muestran a quien puede leer muestras enmascaradas - Miembros de seguridad y superiores - y puede leer los registros, trazas, métricas, excepciones o sesiones de ese servicio; los Visores de seguridad ven qué se encontró y dónde, sin muestras ni entradas. Un valor que solo es de prueba, un valor que el proyecto permite o uno que una regla de depuración ya enmascaró en la ingesta no es una coincidencia.

## Ajustes de las comprobaciones

**Seguridad de datos → Ajustes → Comprobaciones** enumera cada comprobación por grupo, con lo que busca y la gravedad que recibe un fallo para cada sensibilidad. Cada comprobación se puede ajustar para el proyecto, y cada cambio se guarda al momento:

- **Su interruptor** desactiva la comprobación, cuando no encaja con tu forma de trabajar. Sus problemas abiertos y aceptados se resuelven, e indican que la comprobación ya no se ejecuta.
- **Su gravedad** es **Por sensibilidad** tal como viene, o una sola gravedad que recibe cada fallo de la comprobación, contenga lo que contenga su almacén. También vale para los problemas abiertos de la comprobación, y el que pasa a ser crítico por ella inicia entonces su caso y su alerta (consulta [Integraciones de Seguridad de datos](/docs/data-security/integrations)).

Para silenciar una comprobación solo en un almacén, acepta el riesgo en el problema de ese almacén, o marca el problema como que no es un problema. Para un hallazgo que es erróneo, y no un problema que no importa, marca en su lugar el hallazgo como no sensible (consulta [Tipos de datos sensibles](/docs/data-security/data-types#no-sensible-y-nunca-sensible)).

**Comprobar ahora** en un almacén vuelve a leer su configuración y ejecuta sus comprobaciones. **Escanear ahora** muestrea su contenido, y sus comprobaciones se ejecutan cuando termina el escaneo.

## Próximos pasos

:::cards
- [Integraciones de Seguridad de datos](/docs/data-security/integrations): Casos de seguridad, alertas y correos a los propietarios cuando se abre un problema.
- [Flujos de datos, acceso y residencia](/docs/data-security/flows-access-residency): El acceso, las copias y las regiones que leen varias comprobaciones.
- [Cumplimiento de Seguridad de datos](/docs/data-security/compliance): Los requisitos de los marcos de los que cada comprobación es evidencia.
:::
