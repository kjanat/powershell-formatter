#requires -Modules A, @{ModuleName="X"}, B -Version 7.2
#requires -Version 7.2 -Modules @{ModuleName="X"}
#requires -Modules C, @{ModuleName=$x}, D
#requires -Modules @{ModuleName="X";MaximumVersion="1"}
