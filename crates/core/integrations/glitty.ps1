# Dot-source this file once in an interactive PowerShell session.
if (Test-Path Function:\__GlittyOriginalPrompt) { return }
Set-Item Function:\global:__GlittyOriginalPrompt (Get-Item Function:\prompt).ScriptBlock
$global:__GlittyPromptSeen = $false
function global:prompt {
    $ok = $?
    $code = if ($ok) { 0 } elseif ($LASTEXITCODE) { $LASTEXITCODE } else { 1 }
    $esc = [char]27
    $bel = [char]7
    if ($global:__GlittyPromptSeen) { [Console]::Write("$esc]133;D;$code$bel") }
    $global:__GlittyPromptSeen = $true
    $uri = if ($PWD.Provider.Name -eq 'FileSystem') { ([uri]$PWD.ProviderPath).AbsoluteUri } else { '' }
    [Console]::Write("$esc]7;$uri$bel$esc]133;A$bel")
    $label = __GlittyOriginalPrompt
    return "$label$esc]133;B$bel"
}
