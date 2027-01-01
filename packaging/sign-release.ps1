<#
.SYNOPSIS
Signs the draft release the Release workflow made, then publishes it. See
docs/releasing.md.

.DESCRIPTION
Downloads the draft, checks every file against SHA256SUMS.txt, signs that list
with the private key kept off GitHub, uploads SHA256SUMS.txt.sig and publishes.
#>
[CmdletBinding(DefaultParameterSetName = 'Release')]
param(
    # The release, such as v0.2.0.
    [Parameter(Mandatory, ParameterSetName = 'Release', Position = 0)][string]$Tag,
    # Sign a folder of built files instead, without GitHub.
    [Parameter(Mandatory, ParameterSetName = 'Folder')][string]$Folder,
    [Parameter(Mandatory)][string]$Key,
    [securestring]$Passphrase,
    # Do not ask before signing.
    [switch]$Yes,
    [string]$KeysFile = (Join-Path $PSScriptRoot 'update-keys.txt'),
    [string]$Repo = 'Wiibleyde/LiveCraft'
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
. (Join-Path $PSScriptRoot 'release-signing.ps1')

$openssl = Find-OpenSsl
$Key = (Resolve-Path $Key).Path
$temp = $null
try {
    if ($Tag) {
        $release = gh release view $Tag -R $Repo --json isDraft,assets | ConvertFrom-Json
        if ($LASTEXITCODE -ne 0) { throw "No release $Tag" }
        if (-not $release.isDraft) { throw "$Tag is already published" }
        $temp = Join-Path ([IO.Path]::GetTempPath()) "livecraft-sign-$([guid]::NewGuid())"
        New-Item -ItemType Directory $temp | Out-Null
        gh release download $Tag -R $Repo -D $temp
        if ($LASTEXITCODE -ne 0) { throw 'The download failed' }
        $Folder = $temp
    }
    $Folder = (Resolve-Path $Folder).Path
    $sums = Join-Path $Folder 'SHA256SUMS.txt'
    $sig = "$sums.sig"

    $listed = @{}
    foreach ($line in [IO.File]::ReadAllLines($sums)) {
        if ($line -cnotmatch '^([0-9a-f]{64})  ([\w.+-]+)$') { throw "Unexpected line in SHA256SUMS.txt: $line" }
        $listed[$Matches[2]] = $Matches[1]
    }
    $files = @(Get-ChildItem $Folder -File | Where-Object Name -NotIn 'SHA256SUMS.txt', 'SHA256SUMS.txt.sig')
    foreach ($f in $files) {
        if (-not $listed.ContainsKey($f.Name)) { throw "$($f.Name) is not in SHA256SUMS.txt" }
        $hash = (Get-FileHash -Algorithm SHA256 $f.FullName).Hash.ToLowerInvariant()
        if ($hash -ne $listed[$f.Name]) { throw "$($f.Name) does not match SHA256SUMS.txt" }
    }
    if ($files.Count -ne $listed.Count) { throw 'SHA256SUMS.txt lists files that are not there' }
    if ($Tag) {
        $setup = '^LiveCraft-' + [regex]::Escape($Tag.Substring(1)) + '-windows-x64(-unsigned)?-setup\.exe$'
        if (-not ($listed.Keys -match $setup)) { throw "No installer of $Tag in SHA256SUMS.txt" }
    }

    $listed.GetEnumerator() | Sort-Object Name | ForEach-Object { Write-Host "$($_.Value)  $($_.Name)" }
    if (-not $Yes -and (Read-Host 'Sign these files? (y/n)') -ne 'y') { throw 'Nothing signed' }

    if (-not $Passphrase) { $Passphrase = Read-Host 'Passphrase' -AsSecureString }
    Use-Passphrase $Passphrase {
        $public = Get-PublicKey $openssl $Key
        $known = Get-Content $KeysFile | ForEach-Object { ($_ -split '#')[0].Trim() }
        if ($known -notcontains $public) { throw "LiveCraft does not know this key: $public is not in $KeysFile" }
        & $openssl pkeyutl -sign -rawin -inkey $Key -passin env:LIVECRAFT_KEY_PASS -in $sums -out $sig
        if ($LASTEXITCODE -ne 0) { throw 'openssl could not sign' }
    }
    if ((Get-Item $sig).Length -ne 64) { throw 'The signature is not 64 bytes long' }
    Write-Host 'Signed SHA256SUMS.txt'

    if ($Tag) {
        gh release upload $Tag $sig -R $Repo --clobber
        if ($LASTEXITCODE -ne 0) { throw 'The upload failed: the release is still a draft' }
        gh release edit $Tag -R $Repo --draft=false
        if ($LASTEXITCODE -ne 0) { throw 'Signed, but not published: publish the draft on GitHub' }
        Write-Host "Published $Tag"
    }
} finally {
    if ($temp) { Remove-Item -Recurse -Force $temp -ErrorAction SilentlyContinue }
}
