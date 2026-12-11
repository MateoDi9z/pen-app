# Orden manual de la biblioteca

La prioridad la decide la persona, una sola vez por proyecto. Traer un repo, devolverlo, reiniciar PENAPP o desconectar un disco no cambia esa prioridad.

## Alternativas

- **Ordenar la biblioteca en una lista común (elegida).** Se ven todos los proyectos activos una sola vez. La misma prioridad sirve para la Mac y para cada pendrive.
- **Ordenar las tarjetas por separado en cada columna.** Es más directo, pero un proyecto puede aparecer en ambas columnas, y arrastrarlo entre ellas podría confundirse con trasladar archivos.

## Interacción

«Ordenar proyectos» abre una lista compacta. Se puede arrastrar un nombre o subirlo y bajarlo con el teclado. «Listo» guarda el orden; cancelar conserva el anterior. Ambos lados usan el mismo orden por ID de proyecto. Se conserva el orden actual hasta el primer cambio y los proyectos nuevos se agregan al final.

Los botones «Traer» y «Devolver» indican cuántos repos se van a mover, incluidos los casos en que no hay selección y la acción afecta a todos los disponibles. Una columna vacía explica si no hay repos en ese lugar, si falta la carpeta o si el disco está desconectado.

## Varios pendrives

La biblioteca mantiene dos columnas. La Mac muestra sus repos de todos los proyectos. La columna de pendrive muestra solo los del disco elegido; el selector aparece únicamente si hay más de un disco configurado. Cada proyecto identifica su disco de origen cuando hace falta distinguirlo. La disponibilidad de «Devolver» depende de ese disco, incluso si se está viendo otro.

La vista necesita los discos configurados con su estado y el `drive_id` de cada proyecto. Las acciones que todavía operan sobre el primer disco no se ofrecen para otro. Registrar discos y completar el direccionamiento de las operaciones del core corresponde al [issue #14](https://github.com/MateoDi9z/pen-app/issues/14).

## Comprobación

Verificar con datos de prueba la persistencia del orden, la operación por teclado y las vistas con uno y dos discos, incluido un proyecto de un disco desconectado con repos en la Mac. No usar las carpetas de proyectos reales.
