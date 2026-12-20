<#
.SYNOPSIS
Upgrades vendor/mupdf directly from upstream Artifex MuPDF and replays EcclesiaPDF's patch series.

.DESCRIPTION
Clones the requested ArtifexSoftware/mupdf release tag (e.g. 1.28.7, 1.28.8, 1.29.0) into a temporary
working tree, exports a clean LF archive, applies every numbered patch in vendor/mupdf-patches/ (01-*.patch..),
and syncs the vendored include/, source/, scripts/, and resources/ files into vendor/mupdf.

.PARAMETER Tag
Upstream Artifex MuPDF git tag to pull (for example: 1.28.7).

.EXAMPLE
powershell -NoProfile -ExecutionPolicy Bypass -File vendor/scripts/update-mupdf.ps1 -Tag 1.28.7
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Tag,
    [string] $UpstreamUrl = 'https://github.com/ArtifexSoftware/mupdf.git'
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$patchDir = Join-Path $repoRoot 'vendor\mupdf-patches'
$destDir = Join-Path $repoRoot 'vendor\mupdf'

$tmpRoot = Join-Path ([IO.Path]::GetTempPath()) ("ecclesiapdf-mupdf-" + $Tag + "-" + $PID)
$cloneDir = Join-Path $tmpRoot 'clone'
$workDir = Join-Path $tmpRoot 'work'
$tarPath = Join-Path $tmpRoot 'upstream.tar'

New-Item -ItemType Directory -Force -Path $workDir | Out-Null

try {
    Write-Host "Cloning upstream Artifex MuPDF tag $Tag from $UpstreamUrl ..."
    git -c core.autocrlf=false -c core.eol=lf clone --depth 1 --branch $Tag $UpstreamUrl $cloneDir
    if ($LASTEXITCODE -ne 0) { throw "Failed to clone MuPDF tag $Tag" }

    $commit = (git -C $cloneDir rev-parse HEAD).Trim()
    Write-Host "Resolved tag $Tag -> $commit"

    git -C $cloneDir -c core.autocrlf=false -c core.eol=lf archive --format=tar -o $tarPath HEAD
    if ($LASTEXITCODE -ne 0) { throw "git archive failed" }
    tar -xf $tarPath -C $workDir
    if ($LASTEXITCODE -ne 0) { throw "tar extract failed" }

    $patches = Get-ChildItem $patchDir -Filter '*.patch' | Where-Object { $_.Name -match '^\d{2}-' } | Sort-Object Name
    foreach ($p in $patches) {
        Write-Host ("Applying " + $p.Name + " ...")
        git -C $workDir -c core.autocrlf=false -c core.eol=lf apply $p.FullName
        if ($LASTEXITCODE -ne 0) {
            throw "Patch $($p.Name) conflicted on upstream MuPDF $Tag. Inspect $workDir to resolve and refresh the patch."
        }
    }

    $copied = 0
    foreach ($sub in @('include', 'source', 'scripts', 'resources')) {
        $srcSub = Join-Path $workDir $sub
        if (-not (Test-Path $srcSub)) { continue }
        Get-ChildItem -Recurse -File $srcSub | ForEach-Object {
            $rel = $_.FullName.Substring($workDir.Length + 1)
            $target = Join-Path $destDir $rel
            if ((Test-Path $target) -or $rel.StartsWith('include\') -or $rel.StartsWith('source\')) {
                $parent = Split-Path -Parent $target
                if (-not (Test-Path $parent)) { New-Item -ItemType Directory -Force -Path $parent | Out-Null }
                Copy-Item -Force $_.FullName $target
                $copied++
            }
        }
    }
    foreach ($top in @('CHANGES', 'README', 'COPYING', 'CONTRIBUTORS')) {
        $srcTop = Join-Path $workDir $top
        if (Test-Path $srcTop) { Copy-Item -Force $srcTop (Join-Path $destDir $top) }
    }

    Write-Host "Updated vendor/mupdf to upstream MuPDF $Tag ($commit): $copied files synced, $($patches.Count) patches applied cleanly."
}
finally {
    if (Test-Path $tmpRoot) {
        Remove-Item -Recurse -Force $tmpRoot -ErrorAction SilentlyContinue
    }
}
