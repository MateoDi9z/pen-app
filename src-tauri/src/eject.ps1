# PnP consulta a todos los controladores antes de autorizar la extracción física.
$ErrorActionPreference = 'Stop'
$root = $env:PENAPP_EJECT_VOLUME
$volume = Get-Volume -FilePath $root
$disk = Get-Partition -Volume $volume | Get-Disk
if (@($disk).Count -ne 1 -or $disk.IsSystem -or $disk.IsBoot) {
    throw 'El destino no es un disco extraíble inequívoco.'
}
$device = Get-CimInstance Win32_DiskDrive -Filter "Index=$($disk.Number)"
if (!$device.PNPDeviceID) { throw 'No se encontró el dispositivo físico.' }
Add-Type @'
using System.Text;
using System.Runtime.InteropServices;
public static class PenDevice {
    [DllImport("cfgmgr32.dll", CharSet=CharSet.Unicode)]
    public static extern uint CM_Locate_DevNodeW(out uint node, string id, uint flags);
    [DllImport("cfgmgr32.dll", CharSet=CharSet.Unicode)]
    public static extern uint CM_Request_Device_EjectW(uint node, out uint veto, StringBuilder name, uint length, uint flags);
}
'@
[uint32]$node = 0
if ([PenDevice]::CM_Locate_DevNodeW([ref]$node, $device.PNPDeviceID, 0) -ne 0) {
    throw 'El dispositivo ya no está disponible.'
}
[uint32]$veto = 0
$name = New-Object System.Text.StringBuilder 512
$result = [PenDevice]::CM_Request_Device_EjectW($node, [ref]$veto, $name, 512, 0)
if ($result -ne 0) { throw "Extracción rechazada (PnP $result, veto $veto): $name" }
