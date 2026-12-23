#MISE description="Download and unpack pinned benchmark corpora and external Java LSPs using xh"
#USAGE flag "--servers-only" help="Fetch only external LSP servers"
#USAGE flag "--corpora-only" help="Fetch only benchmark corpora"
#USAGE flag "-f --force" help="Re-download and overwrite cached assets"
#USAGE arg "[targets]" var=#true help="Optional server/corpus IDs to fetch (defaults to all)"
$ErrorActionPreference = "Stop"

function Split-UsageList([string]$Raw) {
  if ([string]::IsNullOrWhiteSpace($Raw)) { return @() }
  $items = [System.Collections.Generic.List[string]]::new()
  $sb = [System.Text.StringBuilder]::new()
  $quote = [char]0
  $inToken = $false
  for ($i = 0; $i -lt $Raw.Length; $i++) {
    $c = $Raw[$i]
    if ($quote -ne [char]0) {
      if ($c -eq $quote) {
        $quote = [char]0
      } elseif ($c -eq '\' -and $quote -eq '"' -and ($i + 1) -lt $Raw.Length) {
        $i++
        [void]$sb.Append($Raw[$i])
      } else {
        [void]$sb.Append($c)
      }
    } elseif ($c -eq "'" -or $c -eq '"') {
      $quote = $c
      $inToken = $true
    } elseif ([char]::IsWhiteSpace($c)) {
      if ($inToken) {
        $items.Add($sb.ToString())
        [void]$sb.Clear()
        $inToken = $false
      }
    } elseif ($c -eq '\' -and ($i + 1) -lt $Raw.Length) {
      $i++
      [void]$sb.Append($Raw[$i])
      $inToken = $true
    } else {
      [void]$sb.Append($c)
      $inToken = $true
    }
  }
  if ($inToken) { $items.Add($sb.ToString()) }
  return $items.ToArray()
}

function Should-Run([string]$Id, [string[]]$FilterTargets) {
  if ($FilterTargets.Count -eq 0) { return $true }
  return $FilterTargets -contains $Id
}

$serversOnly = ($env:usage_servers_only -eq "true") -or ($env:SERVERS_ONLY -eq "1")
$corporaOnly = ($env:usage_corpora_only -eq "true") -or ($env:CORPORA_ONLY -eq "1")
$force = ($env:usage_force -eq "true") -or ($env:FORCE -eq "1")
$targets = Split-UsageList $env:usage_targets

$repoRoot = (Get-Location).Path
$corpusDir = Join-Path $repoRoot "target/bench/corpus"
$serverDir = Join-Path $repoRoot "target/bench/servers"
New-Item -ItemType Directory -Path $corpusDir -Force | Out-Null
New-Item -ItemType Directory -Path $serverDir -Force | Out-Null

$tmpRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("java-bench-fetch-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Path $tmpRoot -Force | Out-Null

$unpackVsixCode = {
  param([string]$ArchivePath, [string]$StageDir)
  Add-Type -AssemblyName System.IO.Compression.FileSystem
  New-Item -ItemType Directory -Path $StageDir -Force | Out-Null

  $header = New-Object byte[] 2
  $fs = [System.IO.File]::OpenRead($ArchivePath)
  try {
    $readBytes = $fs.Read($header, 0, 2)
  } finally {
    $fs.Dispose()
  }

  $zipPath = $ArchivePath
  if (($readBytes -eq 2) -and ($header[0] -eq 0x1f) -and ($header[1] -eq 0x8b)) {
    $zipPath = "$ArchivePath.vsix"
    $inStream = [System.IO.File]::OpenRead($ArchivePath)
    try {
      $gzipStream = New-Object System.IO.Compression.GzipStream($inStream, [System.IO.Compression.CompressionMode]::Decompress)
      try {
        $outStream = [System.IO.File]::Create($zipPath)
        try {
          $gzipStream.CopyTo($outStream)
        } finally {
          $outStream.Dispose()
        }
      } finally {
        $gzipStream.Dispose()
      }
    } finally {
      $inStream.Dispose()
    }
    Remove-Item -LiteralPath $ArchivePath -Force
  }

  [System.IO.Compression.ZipFile]::ExtractToDirectory($zipPath, $StageDir)
  Remove-Item -LiteralPath $zipPath -Force
}

$corpora = @(
  @{ Id = "jackson-core"; Slug = "FasterXML/jackson-core"; Tag = "jackson-core-2.18.2" },
  @{ Id = "gson"; Slug = "google/gson"; Tag = "gson-parent-2.11.0" },
  @{ Id = "commons-lang"; Slug = "apache/commons-lang"; Tag = "rel/commons-lang-3.17.0" },
  @{ Id = "ant-ivy"; Slug = "apache/ant-ivy"; Tag = "rel/2.5.2" },
  @{ Id = "gradle-medium"; Slug = "remkop/picocli"; Tag = "v4.7.6" },
  @{ Id = "tomcat"; Slug = "apache/tomcat"; Tag = "11.0.2" },
  @{ Id = "junit-framework"; Slug = "junit-team/junit-framework"; Tag = "r5.11.4" },
  @{ Id = "error-prone"; Slug = "google/error-prone"; Tag = "v2.36.0" }
)

$requiredJobs = @()
$optionalJobs = @()

try {
  if (-not $serversOnly) {
    foreach ($entry in $corpora) {
      if (Should-Run $entry.Id $targets) {
        $job = Start-Job -ScriptBlock {
          param($RepoRoot, $CorpusDir, $TmpRoot, $Id, $Slug, $Tag, $Force)
          $ErrorActionPreference = "Stop"
          Set-Location $RepoRoot

          $dest = Join-Path $CorpusDir $Id
          if ((Test-Path -LiteralPath $dest -PathType Container) -and (-not $Force)) {
            Write-Output "cached: $Id ($dest)"
            return
          }

          $archive = Join-Path $TmpRoot "$Id.tar.gz"
          $url = "https://github.com/$Slug/archive/refs/tags/$Tag.tar.gz"
          [Console]::Error.WriteLine("[bench-fetch] fetching corpus $Id ($Tag)...")
          & xh --quiet --ignore-stdin --download --follow --check-status --output $archive GET $url "Accept-Encoding:gzip"
          if ($LASTEXITCODE -ne 0) { throw "xh failed for $Id (exit $LASTEXITCODE)" }

          $stage = Join-Path $TmpRoot "corpus-$Id"
          New-Item -ItemType Directory -Path $stage -Force | Out-Null
          & tar -xzf $archive -C $stage
          if ($LASTEXITCODE -ne 0) { throw "tar failed for $Id (exit $LASTEXITCODE)" }
          Remove-Item -LiteralPath $archive -Force

          $top = Get-ChildItem -LiteralPath $stage -Directory | Select-Object -First 1
          if (-not $top) { throw "error: failed to locate unpacked directory for $Id" }

          if (Test-Path -LiteralPath $dest) { Remove-Item -LiteralPath $dest -Recurse -Force }
          Move-Item -LiteralPath $top.FullName -Destination $dest
          [Console]::Error.WriteLine("[bench-fetch] ready: $Id ($dest)")
        } -ArgumentList $repoRoot, $corpusDir, $tmpRoot, $entry.Id, $entry.Slug, $entry.Tag, $force
        $requiredJobs += $job
      }
    }

    if (Should-Run "plain-small" $targets) {
      $job = Start-Job -ScriptBlock {
        param($RepoRoot, $CorpusDir, $Force)
        $ErrorActionPreference = "Stop"
        Set-Location $RepoRoot

        $dest = Join-Path $CorpusDir "plain-small"
        if ((Test-Path -LiteralPath $dest -PathType Container) -and (-not $Force)) {
          Write-Output "cached: plain-small ($dest)"
          return
        }

        [Console]::Error.WriteLine("[bench-fetch] generating plain-small...")
        if (Test-Path -LiteralPath $dest) { Remove-Item -LiteralPath $dest -Recurse -Force }
        if (Test-Path -LiteralPath "target/release/xtask.exe") {
          & target/release/xtask.exe bench-gen-plain --out $dest
        } elseif (Test-Path -LiteralPath "target/release/xtask") {
          & target/release/xtask bench-gen-plain --out $dest
        } else {
          & cargo run --release -p xtask -- bench-gen-plain --out $dest
        }
        if ($LASTEXITCODE -ne 0) { throw "plain-small generation failed (exit $LASTEXITCODE)" }
        [Console]::Error.WriteLine("[bench-fetch] ready: plain-small ($dest)")
      } -ArgumentList $repoRoot, $corpusDir, $force
      $requiredJobs += $job
    }
  }

  if (-not $corporaOnly) {
    if (Should-Run "jdtls" $targets) {
      $job = Start-Job -ScriptBlock {
        param($RepoRoot, $ServerDir, $TmpRoot, $Force)
        $ErrorActionPreference = "Stop"
        Set-Location $RepoRoot

        $dest = Join-Path $ServerDir "jdtls"
        if ((Test-Path -LiteralPath $dest -PathType Container) -and (-not $Force)) {
          Write-Output "cached: jdtls ($dest)"
          return
        }

        $archive = Join-Path $TmpRoot "jdtls.tar.gz"
        $stage = Join-Path $TmpRoot "server-jdtls"
        $url = "https://download.eclipse.org/jdtls/snapshots/jdt-language-server-latest.tar.gz"
        [Console]::Error.WriteLine("[bench-fetch] fetching server jdtls...")
        & xh --quiet --ignore-stdin --download --follow --check-status --output $archive GET $url
        if ($LASTEXITCODE -ne 0) { throw "xh failed for jdtls (exit $LASTEXITCODE)" }

        New-Item -ItemType Directory -Path $stage -Force | Out-Null
        & tar -xzf $archive -C $stage
        if ($LASTEXITCODE -ne 0) { throw "tar failed for jdtls (exit $LASTEXITCODE)" }
        Remove-Item -LiteralPath $archive -Force

        $srcDir = $null
        if ((Test-Path -LiteralPath (Join-Path $stage "bin/jdtls")) -or (Test-Path -LiteralPath (Join-Path $stage "bin/jdtls.bat"))) {
          $srcDir = $stage
        } else {
          $sub = Get-ChildItem -LiteralPath $stage -Directory | Select-Object -First 1
          if ($sub -and ((Test-Path -LiteralPath (Join-Path $sub.FullName "bin/jdtls")) -or (Test-Path -LiteralPath (Join-Path $sub.FullName "bin/jdtls.bat")))) {
            $srcDir = $sub.FullName
          }
        }

        if (-not $srcDir) {
          throw "[bench-fetch] warning: jdtls binary not found in archive"
        }

        if (Test-Path -LiteralPath $dest) { Remove-Item -LiteralPath $dest -Recurse -Force }
        Move-Item -LiteralPath $srcDir -Destination $dest
        [Console]::Error.WriteLine("[bench-fetch] ready: jdtls ($dest)")
      } -ArgumentList $repoRoot, $serverDir, $tmpRoot, $force
      $optionalJobs += @{ Id = "jdtls"; Job = $job }
    }

    if (Should-Run "jls" $targets) {
      $job = Start-Job -ScriptBlock {
        param($RepoRoot, $ServerDir, $TmpRoot, $Force, $UnpackFn)
        $ErrorActionPreference = "Stop"
        Set-Location $RepoRoot

        $dest = Join-Path $ServerDir "jls"
        if ((Test-Path -LiteralPath $dest -PathType Container) -and (-not $Force)) {
          Write-Output "cached: jls ($dest)"
          return
        }

        $archive = Join-Path $TmpRoot "jls.vsix"
        $stage = Join-Path $TmpRoot "server-jls"
        $url = "https://marketplace.visualstudio.com/_apis/public/gallery/publishers/georgewfraser/vsextensions/vscode-javac/latest/vspackage"
        [Console]::Error.WriteLine("[bench-fetch] fetching server jls...")
        & xh --quiet --ignore-stdin --download --follow --check-status --output $archive GET $url
        if ($LASTEXITCODE -ne 0) { throw "xh failed for jls (exit $LASTEXITCODE)" }

        & ([scriptblock]::Create($UnpackFn)) $archive $stage

        if (-not (Test-Path -LiteralPath (Join-Path $stage "extension/dist") -PathType Container)) {
          throw "[bench-fetch] warning: jls extension/dist not found in archive"
        }

        if (Test-Path -LiteralPath $dest) { Remove-Item -LiteralPath $dest -Recurse -Force }
        Move-Item -LiteralPath $stage -Destination $dest
        [Console]::Error.WriteLine("[bench-fetch] ready: jls ($dest)")
      } -ArgumentList $repoRoot, $serverDir, $tmpRoot, $force, $unpackVsixCode.ToString()
      $optionalJobs += @{ Id = "jls"; Job = $job }
    }

    if (Should-Run "nbls" $targets) {
      $job = Start-Job -ScriptBlock {
        param($RepoRoot, $ServerDir, $TmpRoot, $Force, $UnpackFn)
        $ErrorActionPreference = "Stop"
        Set-Location $RepoRoot

        $dest = Join-Path $ServerDir "nbls"
        if ((Test-Path -LiteralPath $dest -PathType Container) -and (-not $Force)) {
          Write-Output "cached: nbls ($dest)"
          return
        }

        [Console]::Error.WriteLine("[bench-fetch] fetching server nbls...")
        $metaJson = (& xh --ignore-stdin --body --check-status GET "https://open-vsx.org/api/oracle/oracle-java/latest" | Out-String)
        if ($LASTEXITCODE -ne 0) { throw "xh failed resolving nbls metadata (exit $LASTEXITCODE)" }
        $meta = $metaJson | ConvertFrom-Json
        $downloadUrl = $meta.files.download
        if ([string]::IsNullOrWhiteSpace($downloadUrl)) {
          throw "[bench-fetch] warning: could not resolve nbls download URL from Open VSX"
        }

        $archive = Join-Path $TmpRoot "nbls.vsix"
        $stage = Join-Path $TmpRoot "server-nbls"
        & xh --quiet --ignore-stdin --download --follow --check-status --output $archive GET $downloadUrl
        if ($LASTEXITCODE -ne 0) { throw "xh failed downloading nbls (exit $LASTEXITCODE)" }

        & ([scriptblock]::Create($UnpackFn)) $archive $stage

        $nbcodeCandidates = @(
          (Join-Path $stage "extension/nbcode/bin/nbcode64.exe"),
          (Join-Path $stage "extension/nbcode/bin/nbcode.exe"),
          (Join-Path $stage "extension/nbcode/bin/nbcode.sh"),
          (Join-Path $stage "extension/nbcode/bin/nbcode")
        )
        $found = $nbcodeCandidates | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
        if (-not $found) {
          throw "[bench-fetch] warning: nbls nbcode binary not found in archive"
        }

        if (Test-Path -LiteralPath $dest) { Remove-Item -LiteralPath $dest -Recurse -Force }
        Move-Item -LiteralPath $stage -Destination $dest
        [Console]::Error.WriteLine("[bench-fetch] ready: nbls ($dest)")
      } -ArgumentList $repoRoot, $serverDir, $tmpRoot, $force, $unpackVsixCode.ToString()
      $optionalJobs += @{ Id = "nbls"; Job = $job }
    }
  }

  $status = 0
  foreach ($job in $requiredJobs) {
    Wait-Job -Job $job | Out-Null
    try {
      Receive-Job -Job $job -ErrorAction Stop
    } catch {
      [Console]::Error.WriteLine($_.Exception.Message)
      $status = 1
    } finally {
      Remove-Job -Job $job -Force
    }
  }

  foreach ($entry in $optionalJobs) {
    $sid = $entry.Id
    $job = $entry.Job
    Wait-Job -Job $job | Out-Null
    try {
      Receive-Job -Job $job -ErrorAction Stop
    } catch {
      [Console]::Error.WriteLine("[bench-fetch] warning: failed to fetch optional server '$sid'; continuing with available servers ($($_.Exception.Message))")
    } finally {
      Remove-Job -Job $job -Force
    }
  }

  exit $status
} finally {
  if (Test-Path -LiteralPath $tmpRoot) {
    Remove-Item -LiteralPath $tmpRoot -Recurse -Force -ErrorAction SilentlyContinue
  }
}
