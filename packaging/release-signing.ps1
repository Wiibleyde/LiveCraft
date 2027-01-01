# Shared by release-key.ps1 and sign-release.ps1.

function Find-OpenSsl {
    $places = @("$env:ProgramFiles\Git\mingw64\bin\openssl.exe", "$env:ProgramFiles\Git\usr\bin\openssl.exe")
    foreach ($p in $places) { if (Test-Path $p) { return $p } }
    $onPath = Get-Command openssl -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($onPath) { return $onPath.Source }
    throw 'openssl not found: it comes with Git for Windows'
}

function ConvertTo-Plain([securestring]$text) {
    [Net.NetworkCredential]::new('', $text).Password
}

# Hands the passphrase to openssl through the environment: a command line can
# be read by other programs.
function Use-Passphrase([securestring]$passphrase, [scriptblock]$run) {
    $env:LIVECRAFT_KEY_PASS = ConvertTo-Plain $passphrase
    try { & $run } finally { Remove-Item Env:LIVECRAFT_KEY_PASS -ErrorAction SilentlyContinue }
}

# The public half in hex. An Ed25519 key is the last 32 bytes of its DER form.
function Get-PublicKey([string]$openssl, [string]$key) {
    $der = [IO.Path]::GetTempFileName()
    try {
        & $openssl pkey -in $key -passin env:LIVECRAFT_KEY_PASS -pubout -outform DER -out $der
        if ($LASTEXITCODE -ne 0) { throw 'openssl could not read the key: wrong passphrase?' }
        $bytes = [IO.File]::ReadAllBytes($der)
        if ($bytes.Length -ne 44) { throw "$key is not an Ed25519 key" }
        -join ($bytes[12..43] | ForEach-Object { $_.ToString('x2') })
    } finally {
        Remove-Item $der -ErrorAction SilentlyContinue
    }
}
