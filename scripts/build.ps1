$ErrorActionPreference='Stop'
Set-Location (Split-Path $PSScriptRoot -Parent)
$locator=Join-Path "${env:ProgramFiles(x86)}" 'Microsoft Visual Studio\Installer\vswhere.exe'
$toolsRoot=& $locator -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -latest -property installationPath
if(!$toolsRoot){throw 'MSVC build tools missing'}
$env:Path="$toolsRoot\Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin;$env:Path"
$env:LIBCLANG_PATH="$env:ProgramFiles\LLVM\bin"
$env:CARGO_BUILD_JOBS='4'
$env:GGML_NATIVE='OFF'
$env:RUSTFLAGS="--remap-path-prefix=$env:USERPROFILE=profile -Clink-arg=/PDBALTPATH:%_PDB%"
$env:CL="/d1trimfile:`"$env:USERPROFILE`""
$env:CMAKE_C_FLAGS_RELEASE='/O2 /DNDEBUG /MD /utf-8'
$env:CMAKE_CXX_FLAGS_RELEASE='/O2 /DNDEBUG /MD /utf-8'
npm.cmd ci
if($LASTEXITCODE){throw 'Dependency setup failed'}
npm.cmd test
if($LASTEXITCODE){throw 'Frontend tests failed'}
cargo test --locked --manifest-path src-tauri/Cargo.toml
if($LASTEXITCODE){throw 'Native checks failed'}
npm.cmd run tauri -- build --no-bundle
if($LASTEXITCODE){throw 'Build failed'}
$redist=Get-ChildItem "$toolsRoot\VC\Redist\MSVC\*\x64\Microsoft.VC*.CRT" -Directory | Sort-Object FullName -Descending | Select-Object -First 1
if(!$redist){throw 'Missing Visual C++ runtime'}
New-Item src-tauri/target/redist -ItemType Directory -Force | Out-Null
foreach($name in 'msvcp140.dll','vcruntime140.dll','vcruntime140_1.dll'){
 Copy-Item -LiteralPath (Join-Path $redist.FullName $name) -Destination src-tauri/target/redist
}
npm.cmd run tauri -- bundle --bundles nsis --config src-tauri/bundle.json
if($LASTEXITCODE){throw 'Packaging failed'}
pwsh -NoProfile -File scripts/privacy.ps1 -Mode Tree
if($LASTEXITCODE){throw 'Privacy review failed'}

