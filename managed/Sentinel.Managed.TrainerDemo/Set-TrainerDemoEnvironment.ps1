[CmdletBinding()]
param(
    [Parameter(Mandatory)][Diagnostics.ProcessStartInfo]$StartInfo,
    [string]$PedModel = '0x903978ED51A7B94A',
    [string]$VehicleModel = '0xF061C09618DF81F2'
)

# Apply after the runner finishes removing inherited Sentinel settings.
$StartInfo.Environment['SENTINEL_TRAINER_PED_MODEL'] = $PedModel
$StartInfo.Environment['SENTINEL_TRAINER_VEHICLE_MODEL'] = $VehicleModel
