param([ValidateSet('Tree','History','Staged','Functions','Release')]$Mode='Tree',[string]$Directory='dist')
$ErrorActionPreference='Stop'
function Test-PrivateItem([string]$Path,[string]$Text){
  return ($Path -match '(^|[/\\])(recordings|models|transcripts|summaries|database|logs|settings|temp|\.env[^/]*)([/\\]|$)|\.(pcm|wav|mp3|m4a|aac|ogg|opus|webm|mp4|flac|bin|gguf|onnx|safetensors|sqlite[^/]*|db[3]?(-\w+)?|log|dmp|pem|p12|pfx|key|cer|crt|vtt|srt|pdb|map|partial)$|(transcript|summary|metadata)\.(txt|md|json)$' -or
  $Text -match '(?i)[a-z]:[\\/]+users[\\/]+[^\\/\s]+[\\/]|/(users|home)/[\w.-]+/|gh[pousr]_[a-zA-Z0-9]{36}|-----BEGIN (RSA |OPENSSH )?PRIVATE KEY-----')
}
function Join-ScanLines([string[]]$Lines){ return ($Lines -join "`n") }
function Read-TreePaths([string]$Commit){
 $paths=git -c core.quotePath=false ls-tree -r --name-only $Commit 2>$null
 if($LASTEXITCODE){throw 'History paths unavailable'}
 return $paths
}
function Get-SourceFiles([string]$Root,[string]$Relative=''){
 $here=if($Relative){Join-Path $Root $Relative}else{$Root}
 foreach($entry in Get-ChildItem -Force -LiteralPath $here){
   $path=if($Relative){"$Relative/$($entry.Name)"}else{$entry.Name}
   if($path -in '.git','.superpowers','node_modules','out','dist','coverage','build','.tools','.worktrees','src-tauri/target','src-tauri/gen','target'){continue}
   if($entry.LinkType -in 'SymbolicLink','Junction'){throw 'Source link requires manual inspection'}
   if($entry.PSIsContainer){Get-SourceFiles $Root $path}else{$entry}
 }
}
if($Mode -eq 'Functions'){return}
function Assert-Clean([string]$Name,[string]$Data){
 if(Test-PrivateItem $Name $Data){throw 'Sensitive path, runtime file or credential detected. Match withheld.'}
}
if($Mode -in 'Staged','History'){
 $tracked=git -c core.quotePath=false ls-files --cached
 if($LASTEXITCODE){throw 'Git index unavailable'}
 foreach($file in $tracked){
  $content=git show ":$file" 2>$null
  if($LASTEXITCODE){throw 'Index read failed'}
  Assert-Clean $file (Join-ScanLines $content)
 }
 if($Mode -eq 'History'){
  $commits=git rev-list --all
  if($LASTEXITCODE -or !$commits){throw 'No history to verify'}
  foreach($commit in $commits){
    $diff=git show --format=fuller --no-ext-diff $commit
    if($LASTEXITCODE){throw 'History read failed'}
    Assert-Clean '' (Join-ScanLines $diff)
    Read-TreePaths $commit | ForEach-Object {Assert-Clean $_ ''}
  }
 }
} else {
 if($Mode -eq 'Tree'){
   $items=Get-SourceFiles $PWD.Path
   $Directory='.'
 } else {$items=Get-ChildItem $Directory -Recurse -File}
 function Get-RelPath([string]$Base,[string]$Target){
 if([IO.Path].GetMethod('GetRelativePath',[type[]]@([string],[string]))){
  return [IO.Path]::GetRelativePath($Base,$Target)
 }
 $b=$Base.TrimEnd('\','/')
 if($Target.StartsWith($b,[StringComparison]::OrdinalIgnoreCase)){
  return $Target.Substring($b.Length).TrimStart('\','/')
 }
 return $Target
}
foreach ($item in $items) {
   $bytes=[IO.File]::ReadAllBytes($item.FullName)
   Assert-Clean (Get-RelPath $PWD.Path $item.FullName) ([Text.Encoding]::UTF8.GetString($bytes))
   if ($Mode -eq 'Release'){Assert-Clean '' ([Text.Encoding]::Unicode.GetString($bytes))}
 }
}
if(!(Get-Command gitleaks -ErrorAction SilentlyContinue)){throw 'Install Gitleaks first'}
$prevErr=$ErrorActionPreference
$ErrorActionPreference='Continue'
try{
 if($Mode -eq 'History'){& gitleaks git --redact --log-opts='--all' . 2>&1 | Out-Null}
 elseif($Mode -eq 'Staged'){& gitleaks git --redact --staged . 2>&1 | Out-Null}
 elseif($Mode -eq 'Tree'){& gitleaks dir --redact --config scripts/source-scan.toml $Directory 2>&1 | Out-Null}
 else{& gitleaks dir --redact $Directory 2>&1 | Out-Null}
}finally{$ErrorActionPreference=$prevErr}
if($LASTEXITCODE){throw 'Gitleaks found a potential secret or failed. Details withheld.'}
"Passed $Mode privacy scan"
