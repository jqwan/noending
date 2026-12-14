# Read the updater's signed .NET metadata without running the updater.
$ErrorActionPreference = 'Stop'
$env:PSModulePath = Join-Path $PSHOME 'Modules'
$path = $env:NOENDING_QODER_TRUST_FILE
$signature = Microsoft.PowerShell.Security\Get-AuthenticodeSignature -LiteralPath $path
$certificate = $signature.SignerCertificate
$name = $certificate.GetNameInfo('SimpleName', $false)
$serial = ($certificate.Subject -split ', ') | Where-Object { $_ -like 'SERIALNUMBER=*' }
if ($signature.Status -ne 'Valid' -or $signature.SignatureType -ne 'Authenticode') { exit 1 }
if ($env:NOENDING_QODER_EDITION -ceq 'cn') {
    if ($name -cne 'Alibaba Cloud Computing Co., Ltd.' -or
        -not $certificate.Subject.Contains('O="Alibaba Cloud Computing Co., Ltd."') -or
        $serial -cne 'SERIALNUMBER=91330106673959654P') { exit 1 }
} elseif ($env:NOENDING_QODER_EDITION -cne 'international' -or
    $name -cne 'BRIGHT ZENITH PRIVATE LIMITED' -or
    ($certificate.Subject -split ', ') -cnotcontains 'O=BRIGHT ZENITH PRIVATE LIMITED' -or
    $serial -cne 'SERIALNUMBER=202416120Z') {
    exit 1
}
$assembly = [Reflection.Assembly]::ReflectionOnlyLoad([IO.File]::ReadAllBytes($path))
$type = $assembly.GetType('Qoder.Space.WindowsFastUpdate.TrustAnchorProgram', $true)
$field = $type.GetField('ManifestSha256', [Reflection.BindingFlags]'Public, NonPublic, Static')
[Console]::Write($field.GetRawConstantValue())
