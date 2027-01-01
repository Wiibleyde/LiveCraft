<#
.SYNOPSIS
Creates a key that signs LiveCraft's releases, and adds its public half to
packaging/update-keys.txt. See docs/releasing.md.

.DESCRIPTION
The private key is written encrypted with a passphrase, outside the repository.
Run it once for the key in use and once for the spare.
#>
[CmdletBinding()]
param(
    # Where the private key goes, such as E:\livecraft-release.pem.
    [Parameter(Mandatory)][string]$Path,
    # Says which key it is in update-keys.txt, such as "main" or "spare".
    [Parameter(Mandatory)][ValidatePattern('^[\w .-]+$')][string]$Label,
    [securestring]$Passphrase,
    [string]$KeysFile = (Join-Path $PSScriptRoot 'update-keys.txt')
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
. (Join-Path $PSScriptRoot 'release-signing.ps1')

$Path = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path)
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if ($Path.StartsWith($root + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Keep the private key out of the repository'
}
if (Test-Path $Path) { throw "$Path already exists" }

if (-not $Passphrase) {
    $Passphrase = Read-Host 'Passphrase (12 characters or more)' -AsSecureString
    $again = Read-Host 'Again' -AsSecureString
    if ((ConvertTo-Plain $Passphrase) -cne (ConvertTo-Plain $again)) { throw 'The passphrases differ' }
}
if ($Passphrase.Length -lt 12) { throw 'The passphrase needs 12 characters or more' }

$openssl = Find-OpenSsl
Use-Passphrase $Passphrase {
    # The key only reaches the disk encrypted.
    $plain = & $openssl genpkey -algorithm ed25519
    if ($LASTEXITCODE -ne 0) { throw 'openssl could not make a key' }
    $plain | & $openssl pkcs8 -topk8 -scrypt -passout env:LIVECRAFT_KEY_PASS -out $Path
    if ($LASTEXITCODE -ne 0) { throw 'openssl could not write the key' }
    $public = Get-PublicKey $openssl $Path
    [IO.File]::AppendAllText($KeysFile, "$public # $Label, $(Get-Date -Format yyyy-MM-dd)`n")
    Write-Host "Private key: $Path"
    Write-Host "Public key:  $public, added to $KeysFile"
}
