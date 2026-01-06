param(
  [ValidateSet("user", "project")][string]$Scope = "user",
  [string]$Project = (Get-Location).Path
)

$ErrorActionPreference = "Stop"
$SkillName = "codex-subagent-plugin"

if ($Scope -eq "project" -and -not $Project) {
  throw "-Project is required when -Scope project"
}

$TargetDir = if ($Scope -eq "user") {
  Join-Path $HOME ".codex/skills/$SkillName"
} else {
  Join-Path $Project ".codex/skills/$SkillName"
}

if (-not (Test-Path $TargetDir)) {
  Write-Host "Not installed at $TargetDir (skipped)"
  exit 0
}

Write-Host "Removing $SkillName from $TargetDir..."
Remove-Item -Recurse -Force $TargetDir

Write-Host "✓ Successfully removed $SkillName"
