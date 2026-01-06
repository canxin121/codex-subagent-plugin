param(
  [ValidateSet("user", "project")][string]$Scope = "user",
  [string]$Project = (Get-Location).Path,
  [string]$BinDir = "",
  [switch]$NoBuild
)

$ErrorActionPreference = "Stop"
$SkillName = "codex-subagent-plugin"
$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RepoRoot = (Resolve-Path (Join-Path $ScriptDir ".."))

function Resolve-Bin([string]$dir, [string]$name) {
  $exe = Join-Path $dir "$name.exe"
  if (Test-Path $exe) { return $exe }
  $plain = Join-Path $dir $name
  if (Test-Path $plain) { return $plain }
  return $null
}

function Find-Binary([string]$overrideDir) {
  $search = @()
  if ($overrideDir) { $search += $overrideDir }
  $search += (Join-Path $RepoRoot "target/release")
  $search += (Join-Path $RepoRoot "bin")

  foreach ($dir in $search) {
    if (-not (Test-Path $dir)) { continue }
    $found = Resolve-Bin $dir $SkillName
    if ($found) { return $found }
  }
  return $null
}

$BinaryPath = Find-Binary $BinDir
if (-not $BinaryPath) {
  if ($NoBuild) { throw "Binary not found and -NoBuild is set" }
  if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw "Binary not found and cargo is unavailable; specify -BinDir"
  }
  Write-Host "Building $SkillName (release)..."
  Push-Location $RepoRoot
  cargo build --release
  Pop-Location
  $BinaryPath = Find-Binary ""
}

if (-not $BinaryPath) { throw "Binary still not found after build" }

if ($Scope -eq "project" -and -not $Project) {
  throw "-Project is required when -Scope project"
}

$TargetRoot = if ($Scope -eq "user") {
  Join-Path $HOME ".codex/skills"
} else {
  Join-Path $Project ".codex/skills"
}

$cmd = @($BinaryPath, "install", "--scope", $Scope, "--target", $TargetRoot)

& $cmd

Write-Host ""
Write-Host "✓ Installed $SkillName"
Write-Host "Skill root: $TargetRoot/$SkillName"
Write-Host "Binary: $TargetRoot/$SkillName/bin/$SkillName"
