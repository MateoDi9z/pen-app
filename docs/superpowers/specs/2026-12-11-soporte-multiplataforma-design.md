# PENAPP en macOS, Windows y Linux

Propuesta para revisión, 11 de diciembre de 2026. Complementa el [diseño del motor](../../DESIGN.md).

## Alcance

Instalar, usar y actualizar la app de escritorio y `pen` en macOS, Windows y Linux,
en x86-64 y ARM64. El flujo de préstamo es el mismo: traer, preparar, trabajar,
devolver y verificar antes de liberar espacio. También incluye Vault, migración
de biblioteca, worktrees de Git, resolución de conflictos y expulsión.
Se mantienen el stack Tauri/Rust/Svelte y los textos en español.

## Enfoques

1. **Elegido: usar los sistemas de archivos que monta cada equipo.** Mantiene el repo
   como carpeta común que se puede abrir sin PENAPP. La app decide si puede hacer
   cada operación según el volumen de destino y el contenido real del repo.
2. **Descartado: guardar siempre el repo en un contenedor portátil.** Podría conservar
   metadatos Unix sobre exFAT, pero cambiaría el formato de la biblioteca y obligaría
   a usar PENAPP para acceder al contenido. Vault sigue siendo optativo.

No se instala un controlador APFS, no se reformatea ningún disco y no se promete que
cualquier repo pueda copiarse a cualquier destino. APFS sigue siendo válido en Mac;
exFAT permite intercambio entre los tres sistemas para repos que pueda representar.
El intercambio es **secuencial**: se devuelve en un equipo y se trae en el siguiente,
configurando allí la raíz local y la del pendrive. El catálogo y los pasos de preparación
siguen siendo locales: en el segundo equipo hay que registrar el proyecto y sus repos.
La guía debe explicar ese paso también para acceder a los archivos de Vault. No se
sincronizan préstamos en curso ni se introduce un catálogo compartido.

## Transferencias y recuperación

- Mantener las fotos, estados y configuración existentes en macOS, incluidas las de
  préstamos en curso. Los nombres internos históricos como `mac_root` no justifican
  una migración: en la interfaz se habla del equipo local.
- Antes de modificar el árbol de destino, comprobar sus capacidades en el mismo volumen
  con entradas temporales privadas y/o APIs del sistema. Examinar el árbol que va a
  quedar, incluidos los nombres existentes. Detectar alias por mayúsculas o normalización,
  nombres reservados, rutas no representables, enlaces y permisos que no puedan
  conservarse. No seguir un enlace ni una unión de Windows al recorrer o borrar.
  Rechazar con la ruta y el motivo; nunca renombrar, aplanar ni omitir en silencio.
- Preservar el bit de ejecución y las restricciones de acceso explícitas. Si un `.env`
  con modo `0600` perdería esa restricción en exFAT, o no hay representación verificable
  de una ACL explícita de Windows, rechazar la operación. No traducir permisos por
  aproximación. Para Vault se aplica al ciclo archivo/restauración: si el formato no
  puede reproducir un metadato requerido, no retirar la carpeta original.
- Contemplar la precisión de fechas del volumen. No aceptar dos archivos como iguales
  solo porque tengan el mismo tamaño y una fecha que el destino redondeó: si la
  comparación es ambigua, comprobar contenido. Si no se puede verificar, detenerse.
- Usar temporal y reemplazo atómico, sincronización efectiva y guardas de raíz también
  en Windows. Ante desconexión, falta de permisos, archivo ocupado o volumen distinto
  en la misma ruta, conservar el origen y el estado necesario para recuperar o reintentar.
  Aplicar las mismas garantías a Vault, restauración, migración y limpieza posterior.
- Los enlaces internos de worktrees se reparan con rutas del equipo actual. No convertir
  una referencia externa en permiso para escribir fuera del repo.

## Integraciones del sistema

Conservar un solo motor y una sola cola para la interfaz y `pen`. Aislar las operaciones
dependientes del sistema donde ya se usan. En Linux y macOS, conservar el transporte
local Unix; en Windows usar comunicación local privada del usuario y exclusión entre
procesos equivalente. Dos instancias no pueden tomar el mismo préstamo en paralelo.
Mantener las consultas y transferencias de la CLI con la ventana abierta o cerrada.

Detectar montajes y desmontajes por eventos, sin sondeo periódico. Resolver el volumen
real configurado, no asumir `/Volumes`, una letra fija ni una carpeta `/media` única.
Abrir carpetas y terminales con las herramientas del equipo, ejecutar la preparación
con el entorno del usuario y cancelar también sus procesos hijos. Instalar `pen` sin
pisar un comando ajeno. Para expulsar, comprobar trabajos pendientes y pedir expulsión
al sistema; si está ocupado, mostrar el diagnóstico disponible. No terminar procesos
sin identificación fiable y confirmación expresa. No mostrar éxito por una acción omitida.

## Distribución y documentación

Generar un paquete identificable por sistema y arquitectura; instalar y actualizar
la variante correcta. Conservar el nombre del artefacto que ya buscan las versiones
publicadas de macOS ARM64. Publicar una versión solo cuando estén listos todos los
paquetes previstos; una compilación fallida no debe dejar una versión parcial como
última disponible. No publicar una versión como parte del desarrollo del port.

Actualizar README, guía de contribución, instrucciones de agentes y `docs/DESIGN.md`.
Documentar requisitos de cada sistema, distribución Linux de referencia, instalación
de la app y CLI, desarrollo, actualización, límites del disco y cómo recuperarse de
un fallo. Separar por combinación **compilada**, **probada en CI** y **probada con USB
físico**; la documentación no anticipa resultados que todavía no se obtuvieron.

## Criterios de aceptación

- CI construye las seis variantes; pruebas nativas en cada sistema ejercitan motor,
  configuración anterior, CLI con y sin ventana, y exclusión mutua. Un trabajo de
  compilación cruzada no cuenta como ejecución nativa del binario.
- Pruebas con carpetas temporales: ida y vuelta con `.env`, archivos ignorados y
  worktrees; conflicto, pérdida de conexión y reintento; destino con nombres o
  metadatos incompatibles; archivos con misma fecha redondeada y distinto contenido.
  Para cada fallo, comprobar que el origen sigue disponible e íntegro.
- Guía manual reproducible con datos descartables para instalar, actualizar, traer,
  preparar, devolver, archivar/restaurar, desconectar y expulsar. Incluir un recorrido
  secuencial entre dos sistemas con un volumen compartido compatible. Nunca usar
  la biblioteca real como prueba.

Quedan a criterio de implementación las APIs nativas concretas, los formatos de
instalador y los runners, siempre que cumplan estas garantías y se documenten sus límites.
