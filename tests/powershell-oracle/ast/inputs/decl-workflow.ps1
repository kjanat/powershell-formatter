workflow Build { parallel { Write-Output a }; sequence { Write-Output b }; inlinescript { Write-Output c } }
parallel { 1 }
sequence { 2 }
inlinescript { 3 }
