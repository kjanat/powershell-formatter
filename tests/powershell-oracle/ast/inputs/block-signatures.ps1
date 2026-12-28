#requires -Version:7.4 -RunAsAdministrator
#requires -Modules:Foo
#requires -Module “Another”, ‘Third’
param foo
function Get`-Thing($x
    = 1) { param bar }
function Empty() { }
function Defaults { param($x
 = 2) $x }
