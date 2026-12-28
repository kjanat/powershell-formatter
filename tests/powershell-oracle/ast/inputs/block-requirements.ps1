#requires -Version 7.2 -PSEdition Core
#requires -Modules First, Second
#requires -Modules @{ ModuleName = 'A Module'; ModuleVersion = '1.0'; MaximumVersion = '2.0' }
#requires -Assembly 'A B.dll'
#requires -RunAsAdministrator
[CmdletBinding(SupportsShouldProcess = $true)]
param([Parameter(Mandatory, Position=0)][string]$Name)
# A declaration only.
$Name
