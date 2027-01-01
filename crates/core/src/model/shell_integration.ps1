& {
    Microsoft.PowerShell.Core\Set-StrictMode -Off
    if ($Host.Name -ne 'ConsoleHost' -or !$Host.UI.SupportsVirtualTerminal -or
        $ExecutionContext.SessionState.LanguageMode -ne 'FullLanguage' -or !$function:prompt -or
        $null -ne $global:__GlittyShell -or $global:__VSCodeState -or $global:__VSCodeOriginalPrompt -or
        $function:prompt -match '\](133|633);A' -or $function:PSConsoleHostReadLine -match '\](133|633);C') {
        return
    }
    $global:__GlittyShell = @{
        Prompt = $function:prompt
        Reader = $function:PSConsoleHostReadLine
        History = -1
        PreviousError = $null
        Executing = $false
        Osc = [string][char]27 + ']633;'
    }
    function global:prompt {
        $ok = $global:?
        Microsoft.PowerShell.Core\Set-StrictMode -Off
        $s = $global:__GlittyShell
        $native = $global:LASTEXITCODE
        $last = $global:Error[0]
        $done = $s.Executing
        $s.Executing = $false
        if ($null -eq $s.Reader) {
            $id = [long](Microsoft.PowerShell.Core\Get-History -Count 1).Id
            $done = $s.History -ge 0 -and $s.History -ne $id
            $s.History = $id
        }
        $prefix = ''
        if ($done) {
            $code = [int](!$ok)
            # A failing cmdlet can leave a previous native exit code intact.
            if (!$ok -and $native -is [int] -and $native -ne 0 -and
                ($null -eq $last -or [object]::ReferenceEquals($last,$s.PreviousError) -or
                 $last.FullyQualifiedErrorId -in 'NativeCommandError','NativeCommandErrorMessage','ProgramExitedWithNonZeroCode')) {
                $code = $native
            }
            $prefix = $s.Osc + 'D;' + $code + [char]7
        }
        $cwd = ''
        if ($PWD.Provider.Name -eq 'FileSystem') {
            $path = [string]$PWD.ProviderPath
            if ($path.Length -le 4096 -and $path -notmatch '[\x00-\x1f\x7f-\x9f\u2028-\u202e\u2066-\u2069]') {
                $cwd = $path.Replace('\', '\\').Replace(';', '\x3b').Replace(' ', '\x20')
            }
        }
        [Console]::Write($prefix + $s.Osc + 'P;Cwd=' + $cwd + [char]7 + $s.Osc + 'A' + [char]7)
        $original = $s.Prompt
        # Restore the success flag without adding a record to the error list.
        if (!$ok) {
            Microsoft.PowerShell.Utility\Write-Error 'previous command failed' -ErrorAction Ignore
        }
        $visible = & $original
        if ($global:LASTEXITCODE -ne $native) { $global:LASTEXITCODE = $native }
        $s.PreviousError = $global:Error[0]
        [string]$visible + $s.Osc + 'B' + [char]7
    }
    if ($global:__GlittyShell.Reader) {
        function global:PSConsoleHostReadLine {
            $line = & ($global:__GlittyShell.Reader)
            if (![string]::IsNullOrWhiteSpace($line)) {
                $global:__GlittyShell.PreviousError = if ($global:Error.Count) { $global:Error[0] }
                $global:__GlittyShell.Executing = $true
                [Console]::Write($global:__GlittyShell.Osc + 'C' + [char]7)
            }
            $line
        }
    }
}
