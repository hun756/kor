$ErrorActionPreference = "Stop"

$Here = Split-Path -Parent $MyInvocation.MyCommand.Path
$Repo = (Resolve-Path (Join-Path $Here "..\..")).Path
$OutDir = Join-Path $Here "web"
$Entry = Join-Path $Here "sim.kr"
$Output = Join-Path $OutDir "sim.wasm"

$Kor = $env:KOR_BIN
if ([string]::IsNullOrWhiteSpace($Kor)) {
    $OnPath = Get-Command kor -ErrorAction SilentlyContinue
    if ($null -ne $OnPath) {
        $Kor = $OnPath.Source
    } else {
        # Prefer the most recently built binary: a stale release build from an
        # older sprint must not shadow a fresh debug build.
        $Best = $null
        $BestTime = [DateTime]::MinValue
        foreach ($Rel in @("target\release\kor.exe", "target\debug\kor.exe", "target\release\kor", "target\debug\kor")) {
            $Candidate = Join-Path $Repo $Rel
            if (Test-Path $Candidate) {
                $Stamp = (Get-Item $Candidate).LastWriteTimeUtc
                if ($null -eq $Best -or $Stamp -gt $BestTime) {
                    $Best = $Candidate
                    $BestTime = $Stamp
                }
            }
        }
        $Kor = $Best
    }
}
if ([string]::IsNullOrWhiteSpace($Kor)) {
    throw "kor binary not found: build kor-cli (`cargo build -p kor-cli`) or set KOR_BIN"
}

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$KorArgs = @("build", "--target", "wasm32", "--lib", $Entry, "-o", $Output)
& $Kor @KorArgs
if ($LASTEXITCODE -ne 0) {
    throw "kor build --target wasm32 --lib failed with exit code $LASTEXITCODE"
}
if (-not (Test-Path $Output)) {
    throw "expected wasm output was not produced: $Output"
}
$Size = (Get-Item $Output).Length
Write-Host "Built $Output ($Size bytes)"
