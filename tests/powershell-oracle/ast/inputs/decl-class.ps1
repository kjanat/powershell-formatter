[System.Obsolete()]
class Child : System.Exception, System.IDisposable {
    [ValidateRange(0, 3)]
    hidden [int] $Level = 1
    static [string] $Name
    [string] ${a`-b}; [string] $script:Other
    Child([string]$message) : base($message) { $this.Level = 2 }
    Child() {}
    static Child() {}
    [void] Dispose() {}
    [Obsolete()] hidden static [int] Scale([int]$n) { return $n * 2 }
}
