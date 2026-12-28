data { 'unbound' }
data Messages {
    @{ Name = 'hello'; Enabled = $true }
}
data Localized -SupportedCommand ConvertFrom-StringData, 'Get-Text' {
    Get-Text 'Greeting'
}
data -SupportedCommand $allowed { Get-Message }
data -s:Get-Text { Get-Text }
