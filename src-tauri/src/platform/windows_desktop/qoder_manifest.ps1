# Read the updater's signed .NET metadata without running the updater.
$ErrorActionPreference = 'Stop'
$env:PSModulePath = Join-Path $PSHOME 'Modules'
$path = $env:NOENDING_QODER_TRUST_FILE
$signature = Microsoft.PowerShell.Security\Get-AuthenticodeSignature -LiteralPath $path
$certificate = $signature.SignerCertificate
if ($signature.Status -ne 'Valid' -or
    $certificate.GetNameInfo('SimpleName', $false) -cne 'BRIGHT ZENITH PRIVATE LIMITED' -or
    ($certificate.Subject -split ', ') -cnotcontains 'O=BRIGHT ZENITH PRIVATE LIMITED' -or
    ($certificate.Subject -split ', ') -cnotcontains 'SERIALNUMBER=202416120Z') {
    exit 1
}
$assembly = [Reflection.Assembly]::ReflectionOnlyLoad([IO.File]::ReadAllBytes($path))
$type = $assembly.GetType('Qoder.Space.WindowsFastUpdate.TrustAnchorProgram', $true)
$field = $type.GetField('ManifestSha256', [Reflection.BindingFlags]'Public, NonPublic, Static')
[Console]::Write($field.GetRawConstantValue())
