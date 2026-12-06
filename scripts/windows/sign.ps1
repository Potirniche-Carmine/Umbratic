[CmdletBinding()]
param([string[]]$Path, [switch]$Check)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))
function Get-Setting([string]$Name, [string]$Default = '') { $value = [Environment]::GetEnvironmentVariable($Name); if ($value) { $value } else { $Default } }
$endpoint = Get-Setting 'UMBRATIC_WINDOWS_SIGN_ENDPOINT' 'https://eus.codesigning.azure.net/'
$account = Get-Setting 'UMBRATIC_WINDOWS_SIGN_ACCOUNT' 'Relua'
$certificateProfile = Get-Setting 'UMBRATIC_WINDOWS_SIGN_PROFILE' 'ReluaPublicTrust'
$subscription = Get-Setting 'UMBRATIC_WINDOWS_SIGN_SUBSCRIPTION' '36aaaf05-877f-4d84-8bbc-8639e76711d4'
$resourceGroup = Get-Setting 'UMBRATIC_WINDOWS_SIGN_RESOURCE_GROUP' 'Relua'
# The signing client is pinned; change the version and the package checksum together.
$clientName = 'Microsoft.ArtifactSigning.Client'
$clientVersion = '1.0.151'
$clientHash = '35375A4BC4E1102DA729FC3D8D9925F774C3BAAE6B8B7FF6398D948CA9AB0D8A'
$scratch = Join-Path $root '.build\local\signing'
$client = Join-Path $scratch "$clientName.$clientVersion"
$dlib = Join-Path $client 'Azure.CodeSigning.Dlib.dll'
$metadata = Join-Path $scratch 'metadata.json'
$timestamp = 'http://timestamp.acs.microsoft.com'
$programFiles = if ($env:ProgramW6432) { $env:ProgramW6432 } else { $env:ProgramFiles }

function Invoke-Native([string]$Program, [string[]]$Arguments) {
    $ErrorActionPreference = 'Continue'
    $output = @(& $Program @Arguments 2>&1)
    [pscustomobject]@{
        Code = $LASTEXITCODE
        Output = @($output | Where-Object { $_ -isnot [Management.Automation.ErrorRecord] } | ForEach-Object { "$_" })
        Text = (@($output | ForEach-Object { "$_" }) -join "`n").Trim()
    }
}
function Find-SignTool {
    Get-ChildItem -LiteralPath (Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin') -Directory -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match '^\d+\.\d+\.\d+\.\d+$' -and [version]$_.Name -ge [version]'10.0.22621.0' -and (Test-Path -LiteralPath (Join-Path $_.FullName 'x64\signtool.exe')) } |
        Sort-Object { [version]$_.Name } -Descending | Select-Object -First 1 | ForEach-Object { Join-Path $_.FullName 'x64\signtool.exe' }
}
function Find-DotNet {
    $native = (Get-ItemProperty -LiteralPath 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment' -Name PROCESSOR_ARCHITECTURE -ErrorAction SilentlyContinue).PROCESSOR_ARCHITECTURE
    $folder = if ($native -eq 'ARM64') { 'dotnet\x64' } else { 'dotnet' }
    Get-ChildItem -LiteralPath (Join-Path $programFiles "$folder\shared\Microsoft.NETCore.App") -Directory -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match '^(\d+)\.\d+\.\d+$' -and [int]$Matches[1] -ge 10 } |
        Sort-Object { [version]$_.Name } -Descending | Select-Object -First 1 | ForEach-Object Name
}
function Find-AzureCli {
    $command = Get-Command az.cmd -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($command) { return $command.Source }
    $default = Join-Path $programFiles 'Microsoft SDKs\Azure\CLI2\wbin\az.cmd'
    if (Test-Path -LiteralPath $default) { return $default }
}
function Test-MicrosoftSignature([string]$File) {
    $signature = Get-AuthenticodeSignature -LiteralPath $File
    return $signature.Status -eq 'Valid' -and $signature.SignerCertificate.Subject -match '(^|,\s*)O=Microsoft Corporation(,|$)'
}
function Get-SigningClient {
    if (-not (Test-Path -LiteralPath $dlib)) {
        New-Item -ItemType Directory -Path $scratch -Force | Out-Null
        $id = $clientName.ToLowerInvariant()
        $download = Join-Path $scratch "$id.$clientVersion.nupkg"
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
        try { Invoke-WebRequest -UseBasicParsing -Uri "https://api.nuget.org/v3-flatcontainer/$id/$clientVersion/$id.$clientVersion.nupkg" -OutFile $download }
        catch { throw "Could not download the $clientName $clientVersion package from nuget.org; check the internet connection." }
        try {
            if ((Get-FileHash -LiteralPath $download -Algorithm SHA256).Hash -ne $clientHash) { throw "The downloaded $clientName $clientVersion package does not match its pinned checksum; it was not used." }
            $partial = "$client.partial"
            foreach ($folder in @($partial, $client)) { if (Test-Path -LiteralPath $folder) { Remove-Item -LiteralPath $folder -Recurse -Force } }
            New-Item -ItemType Directory -Path $partial | Out-Null
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            $zip = [IO.Compression.ZipFile]::OpenRead($download)
            try {
                foreach ($entry in $zip.Entries) {
                    if ($entry.FullName -match '^bin/x64/[^/]+$') { [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, (Join-Path $partial $entry.Name), $true) }
                }
            } finally { $zip.Dispose() }
            Move-Item -LiteralPath $partial -Destination $client
        } finally { Remove-Item -LiteralPath $download -Force -ErrorAction SilentlyContinue }
    }
    foreach ($file in @(Get-ChildItem -LiteralPath $client -Filter *.dll -File)) {
        if (-not (Test-MicrosoftSignature $file.FullName)) { throw "The signing client file $($file.Name) does not carry a valid Microsoft signature; delete $client and try again." }
    }
    if (-not (Test-Path -LiteralPath $dlib)) { throw "The $clientName package has no x64 Azure.CodeSigning.Dlib.dll; delete $client and try again." }
    return $dlib
}

$missing = [Collections.Generic.List[string]]::new()
$found = [Collections.Generic.List[string]]::new()
if ($endpoint -notmatch '^https://[a-z0-9-]+\.codesigning\.azure\.net/?$') { $missing.Add('Set UMBRATIC_WINDOWS_SIGN_ENDPOINT to the signing account''s https://<region>.codesigning.azure.net/ endpoint.') }
if (-not $account) { $missing.Add('Set UMBRATIC_WINDOWS_SIGN_ACCOUNT to your Azure Artifact Signing account name.') }
if (-not $certificateProfile) { $missing.Add('Set UMBRATIC_WINDOWS_SIGN_PROFILE to your Azure Artifact Signing certificate profile name.') }
$signTool = Find-SignTool
if ($signTool) { $found.Add("signtool: $signTool") } else { $missing.Add('Install the Windows 10/11 SDK 10.0.22621 or later, which provides x64 signtool.exe.') }
$dotNet = Find-DotNet
if ($dotNet) { $found.Add(".NET runtime: $dotNet") } else { $missing.Add('Install the x64 .NET 10 runtime, which the Azure signing client needs.') }
try { $null = Get-SigningClient; $found.Add("Signing client: $clientName $clientVersion, signed by Microsoft ($dlib)") } catch { $missing.Add($_.Exception.Message) }
$az = Find-AzureCli
if (-not $az) { $missing.Add('Install the Azure CLI, then sign in with: az login') }
else {
    $found.Add("Azure CLI: $az")
    $azFolder = Split-Path $az -Parent
    if (-not (Get-Command az.cmd -CommandType Application -ErrorAction SilentlyContinue)) { $env:PATH = "$azFolder;$env:PATH" }
}

if ($Check) {
    if ($az) {
        $token = Invoke-Native $az @('account', 'get-access-token', '--resource', 'https://codesigning.azure.net', '--query', 'expiresOn', '--output', 'tsv')
        if ($token.Code -ne 0) { $missing.Add('Sign in to Azure with: az login') }
        else {
            $found.Add('Azure sign-in: a code signing token is available')
            if ($account -and $certificateProfile -and $subscription -and $resourceGroup) {
                $url = "https://management.azure.com/subscriptions/$subscription/resourceGroups/$resourceGroup/providers/Microsoft.CodeSigning/codeSigningAccounts/$account/certificateProfiles/$($certificateProfile)?api-version=2024-09-30-preview"
                $lookup = Invoke-Native $az @('rest', '--method', 'get', '--url', $url, '--query', 'properties.status', '--output', 'tsv')
                $status = ($lookup.Output -join '').Trim()
                if ($lookup.Code -ne 0) { $missing.Add("Certificate profile `"$certificateProfile`" in signing account `"$account`" was not found.") }
                elseif ($status -and $status -ne 'Active') { $missing.Add("Certificate profile `"$certificateProfile`" is $status; it must be Active before signing.") }
                else { $found.Add("Certificate profile: $certificateProfile in $account ($status)") }
            }
        }
    }
    foreach ($line in $found) { Write-Host $line }
    if ($missing.Count) { foreach ($line in $missing) { [Console]::Error.WriteLine($line) }; exit 1 }
    Write-Host 'Windows signing is ready.'
    exit 0
}

if ($missing.Count) { throw ($missing -join "`n") }
if (-not $Path) { throw 'Name the files to sign with -Path.' }
$files = @($Path | ForEach-Object { (Resolve-Path -LiteralPath $_).ProviderPath })
$settings = [ordered]@{
    Endpoint = $endpoint
    CodeSigningAccountName = $account
    CertificateProfileName = $certificateProfile
    ExcludeCredentials = @('EnvironmentCredential', 'ManagedIdentityCredential', 'WorkloadIdentityCredential', 'SharedTokenCacheCredential',
        'VisualStudioCredential', 'VisualStudioCodeCredential', 'AzurePowerShellCredential', 'AzureDeveloperCliCredential', 'InteractiveBrowserCredential')
}
[IO.File]::WriteAllText($metadata, ($settings | ConvertTo-Json), [Text.UTF8Encoding]::new($false))
for ($index = 0; $index -lt $files.Count; $index += 32) {
    $batch = @($files[$index..([Math]::Min($index + 31, $files.Count - 1))])
    $signed = Invoke-Native $signTool (@('sign', '/fd', 'SHA256', '/tr', $timestamp, '/td', 'SHA256', '/dlib', $dlib, '/dmdf', $metadata) + $batch)
    if ($signed.Code -ne 0) { throw "signtool could not sign:`n$($signed.Text)" }
    $verified = Invoke-Native $signTool (@('verify', '/pa') + $batch)
    if ($verified.Code -ne 0) { throw "signtool could not verify the new signatures:`n$($verified.Text)" }
}
Write-Host "Signed $($files.Count) file(s) with $certificateProfile."
