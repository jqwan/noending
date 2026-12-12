#requires -Version 7.2
# Offline release audit. This never runs the installer, edits an installation,
# records an approval, or treats a local digest as a publisher signature.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Installer,
    [string]$Installation = (Join-Path $env:ProgramFiles 'ZCode')
)
$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw 'Windows is required' }
$installerPath = (Get-Item -LiteralPath $Installer).FullName
$source = [IO.File]::Open($installerPath, 'Open', 'Read', 'Read')
$held = [Collections.Generic.List[IO.Stream]]::new()
$archive = $null
try {
    $signature = Microsoft.PowerShell.Security\Get-AuthenticodeSignature -LiteralPath $installerPath
    $publisher = $signature.SignerCertificate
    if ($signature.Status -ne 'Valid' -or $signature.SignatureType -ne 'Authenticode' -or
        $publisher.GetNameInfo('SimpleName',$false) -cne '北京智谱华章科技股份有限公司' -or
        $publisher.Subject -notmatch '(?:^|, )SERIALNUMBER=91110108MA01KP2T5U(?:,|$)') {
        throw 'The embedded signature does not verify the ZCode publisher'
    }
    # Electron NSIS embeds a size-prefixed 7z payload before the PE certificate
    # table. Never inspect an archive embedded in unsigned certificate data.
    $reader = [IO.BinaryReader]::new($source)
    $source.Position = 0x3c
    $pe = $reader.ReadUInt32()
    $source.Position = $pe
    if ($reader.ReadUInt32() -ne 0x4550) {throw 'Not a PE image'}
    $source.Position = $pe + 24
    $directories = switch ($reader.ReadUInt16()) {
        0x10b {96}
        0x20b {112}
        default {throw 'Unknown PE optional header'}
    }
    $source.Position = $pe + 24 + $directories + 8 * 4
    $cert = $reader.ReadUInt32()
    if ($cert + $reader.ReadUInt32() -ne $source.Length) {throw 'Unexpected PE certificate extent'}
    $source.Position = 0
    $header = [Text.Encoding]::Latin1.GetString($reader.ReadBytes([Math]::Min([int64]$cert, [int64]16777216)))
    $start = $header.IndexOf([Text.Encoding]::Latin1.GetString([Convert]::FromHexString('377abcaf271c')), [StringComparison]::Ordinal)
    if ($start -lt 4 -or !$header.Contains('NullsoftInst')) { throw 'Unknown ZCode installer layout' }
    $source.Position = $start - 4
    $size = $reader.ReadUInt32()
    $source.Position = $start + 12
    if ($start + $size -gt $cert -or $size -ne 32 + $reader.ReadUInt64() + $reader.ReadUInt64()) {
        throw 'Invalid embedded archive extent'
    }
    $tmp = Join-Path ([IO.Path]::GetTempPath()) ([IO.Path]::GetRandomFileName())
    $archive = [IO.File]::Open($tmp,'CreateNew','ReadWrite','Read')
    $source.Position = $start
    $remaining = $size
    while ($remaining -gt 0) {
        $block = $reader.ReadBytes([Math]::Min([int64]1048576,[int64]$remaining))
        if (!$block.Length) {throw 'Truncated installer'}
        $archive.Write($block)
        $remaining -= $block.Length
    }
    $archive.Flush()
    $report = foreach ($relative in 'ZCode.exe','resources/app.asar','resources/glm/zcode.cjs') {
        $file = [IO.File]::Open((Join-Path $Installation $relative), 'Open','Read','Read')
        $held.Add($file)
        $local = [Security.Cryptography.SHA256]::HashData($file)
        # Stream the named entry only. Do not unpack paths from the installer.
        $info = [Diagnostics.ProcessStartInfo]::new((Join-Path ([Environment]::SystemDirectory) 'tar.exe'))
        $info.UseShellExecute = $false
        $info.CreateNoWindow = $true
        $info.RedirectStandardOutput = $true
        foreach ($arg in '-xOf',$tmp,$relative) {$info.ArgumentList.Add($arg)}
        $tar = [Diagnostics.Process]::Start($info)
        try {
            $expected = [Security.Cryptography.SHA256]::HashData($tar.StandardOutput.BaseStream)
            $tar.WaitForExit()
            if ($tar.ExitCode -ne 0 -or !$file.Length -or ![Linq.Enumerable]::SequenceEqual($expected,$local)) {
                throw "Signed distribution mismatch for $relative"
            }
        } finally { $tar.Dispose() }
        [pscustomobject]@{File=$relative; SHA256=[Convert]::ToHexString($expected)}
    }
    $report
} finally {
    foreach ($file in $held) {$file.Dispose()}
    if ($archive) {
        $archive.Dispose()
        [IO.File]::Delete($tmp)
    }
    $source.Dispose()
}
