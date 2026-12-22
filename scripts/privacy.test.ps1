$ErrorActionPreference='Stop'
if (!(Test-Path ./scripts/privacy.ps1)) { throw 'Privacy gate missing' }
. ./scripts/privacy.ps1 -Mode Functions
foreach ($file in 'call.WAV','test.sqlite-wal','recordings/a','Model.bin','cert.pem','transcript.txt','.env.local','Meeting.db-journal') {
 if (!(Test-PrivateItem $file '')) { throw 'Runtime data allowed' }
}
foreach ($value in (('C:'+'\Users\'+'example\private')),('gh'+'p_'+('A'*36))) {
 if (!(Test-PrivateItem 'test.rs' $value)) { throw 'Private text allowed' }
}
if (Test-PrivateItem Cargo.lock 'version = 4') { throw 'Lockfile refused' }
if ((Join-ScanLines @('one','two')) -cne "one`ntwo") {throw 'Expected a line feed'}
$probe=Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
$nested=New-Item -ItemType Directory -Path (Join-Path $probe 'future/module') -Force
$fixture=New-Item -ItemType File -Path (Join-Path $nested.FullName 'example.txt')
try {
  if ($fixture.FullName -notin @((Get-SourceFiles $probe).FullName)) {throw 'Unexpected directory omitted'}
} finally {
  Remove-Item -LiteralPath $fixture.FullName
  Remove-Item -LiteralPath $nested.FullName
  Remove-Item -LiteralPath (Join-Path $probe 'future')
  Remove-Item -LiteralPath $probe
}
& {
  function git { $global:LASTEXITCODE=1 }
  $failed=$false
  try { Read-TreePaths 'test' } catch { $failed=$_.Exception.Message -eq 'History paths unavailable' }
  if(!$failed){ throw 'Failed Git listing accepted' }
  $global:LASTEXITCODE=0
}
'Privacy checks passed'
