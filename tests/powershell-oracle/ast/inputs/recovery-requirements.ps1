#requires -Version abc
#requires -Version 7 -Version 6
#requires -Foo bar
#requires -Version:7.0
#requires -Version $x
#requires -PSEdition Unknown
#requires -Assembly
1
#requires -PSSnapin Foo -Version 3 -Modules A
#requires -PSSnapin Foo -Version bad
#requires -PSSnapin Foo,Bar
#requires -PSSnapin Foo -PSSnapin Bar
#requires -Modules @{ ModuleName = 'Unversioned' }
#requires -Modules @{ ModuleName = 'Invalid'; ModuleVersion = 'bad' }
#requires -Modules @{ ModuleName = 'Test'; RequiredVersion = '2.0'; ModuleVersion = '1.0' }
#requires -Modules @{ ModuleName = $x }
#requires -Modules @{ ModuleName = 'X'; ModuleVersion = '01.0'; GUID = '00000000000000000000000000000001' }
#requires -Modules @{ ModuleName = 'Y'; MaximumVersion = '1.*' }
#requires -Modules a,
#requires -Modules a,$x
#requires -Modules $x,a
#requires -Version 7,
