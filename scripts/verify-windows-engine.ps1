# Verifies the VM engine in a Windows build folder against its runtime manifest and the pin
# compiled into Bridge: every manifest file present with its size and SHA-256, nothing else
# under native/qemu, and the QEMU source notice for the pinned source archive. Bridge refuses to
# start a workspace when any of this differs, so CI checks it where the build is staged and again
# on the uploaded artifact as testers download it.
param(
  [Parameter(Mandatory)][string]$Artifact,
  [Parameter(Mandatory)][string]$Native,
  [Parameter(Mandatory)][string]$Inputs
)
$ErrorActionPreference = 'Stop'
$source = Get-Content $Native -Raw
if ($source -notmatch '(?s)fn runtime_manifest_pin\(\) -> FilePin \{.*?bytes: (\d+),\s*sha256: "([0-9a-f]{64})"') { throw 'Runtime manifest pin not found' }
$pinBytes = [long]$Matches[1]; $pinSha = $Matches[2]
$policy = Get-Content $Inputs -Raw | ConvertFrom-Json
if ($policy.runtimeManifest.bytes -ne $pinBytes -or $policy.runtimeManifest.sha256 -ne $pinSha) { throw 'Runtime inputs and native pin differ' }
$root = (Resolve-Path $Artifact).Path
$qemuRoot = Join-Path $root 'native/qemu'
$manifestPath = Join-Path $qemuRoot 'provenance/runtime-manifest.json'
if ((Get-Item $manifestPath).Length -ne $pinBytes -or (Get-FileHash $manifestPath -Algorithm SHA256).Hash.ToLowerInvariant() -ne $pinSha) { throw 'Engine manifest differs from the native pin' }
$manifest = Get-Content $manifestPath -Raw | ConvertFrom-Json
$expected = @('provenance/runtime-manifest.json') + @($manifest.files.path)
# -Force: files with the hidden attribute count too.
$actual = @(Get-ChildItem $qemuRoot -File -Recurse -Force | ForEach-Object { [IO.Path]::GetRelativePath($qemuRoot, $_.FullName).Replace('\', '/') })
$difference = Compare-Object ($expected | Sort-Object) ($actual | Sort-Object)
if ($difference) {
  $difference | ForEach-Object { Write-Output "$(if ($_.SideIndicator -eq '<=') { 'missing' } else { 'unexpected' }): $($_.InputObject)" }
  throw 'Engine inventory differs from its manifest'
}
foreach ($row in $manifest.files) {
  $file = Join-Path $qemuRoot $row.path
  if ((Get-Item $file -Force).Length -ne $row.bytes -or (Get-FileHash $file -Algorithm SHA256).Hash.ToLowerInvariant() -ne $row.sha256) { throw "Engine file differs: $($row.path)" }
}
$sourceSha = $policy.assets.'bridge-windows-runtime-source.zip'.sha256
if (!(Get-Content (Join-Path $root 'QEMU-SOURCE.txt') -Raw).Contains("SHA256: $sourceSha")) { throw 'QEMU source notice differs' }
Write-Output "Verified $($actual.Count) engine files under native/qemu, including native/qemu/provenance/runtime-manifest.json."
