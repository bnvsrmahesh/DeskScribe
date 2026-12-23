param([switch]$Gpu)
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
$bundle='src-tauri/bundle.json'
if($Gpu){
 if(!(Test-Path "$env:VULKAN_SDK/Bin/glslc.exe")){throw 'Set VULKAN_SDK to the x64 Vulkan SDK directory'}
 $env:Path="$env:VULKAN_SDK\Bin;$env:Path"
 $release='src-tauri/target/release'
 try{
  for($attempt=0;$attempt -lt 2;$attempt++){
   cargo build --locked --release --manifest-path src-tauri/Cargo.toml --bin worker --features gpu,custom-protocol
   if(!$LASTEXITCODE){break}
   if($attempt){throw 'Vulkan worker build failed. Check the Vulkan SDK and MSBuild diagnostics.'}
   # Work around nested MSBuild path limits and duplicate RTE16 decorations
   # in whisper-rs-sys 0.15.0. Only change generated copies in target/.
   $changed=$false
   foreach($out in Get-ChildItem "$release/build/whisper-rs-sys-*/out" -Directory){
    $cache=Join-Path $out.FullName 'build/CMakeCache.txt'
    if(!(Test-Path $cache) -or !(Select-String -Path $cache -Pattern '^GGML_VULKAN:BOOL=ON')){continue}
    $vk=Join-Path $out.FullName 'whisper.cpp/ggml/src/ggml-vulkan'
    $cm=Join-Path $vk 'CMakeLists.txt'
    $source=[IO.File]::ReadAllText($cm)
    $needle='SOURCE_DIR ${CMAKE_CURRENT_SOURCE_DIR}/vulkan-shaders'
    $short=(Join-Path $PWD '.superpowers/shader').Replace('\','/')
    if($source.Contains($needle) -and !$source.Contains($short)){
     [IO.File]::WriteAllText($cm,$source.Replace($needle,"BINARY_DIR `"$short`"`n        "+$needle))
     $changed=$true
    }
    $copy=Join-Path $vk 'vulkan-shaders/copy_to_quant.comp'
    $source=[IO.File]::ReadAllText($copy)
    $include='#include "rte.glsl"'
    if($source.Contains($include) -and !$source.Contains("#ifndef SET_ROWS`n"+$include) -and (Select-String (Join-Path $vk 'vulkan-shaders/generic_binary_head.glsl') -SimpleMatch $include)){
     [IO.File]::WriteAllText($copy,$source.Replace($include,"#ifndef SET_ROWS`n"+$include+"`n#endif"))
     $changed=$true
    }
   }
   if(!$changed){throw 'Vulkan worker build failed'}
  }
  Copy-Item "$release/worker.exe" "$release/worker-gpu.exe" -Force
 }finally{
  cargo build --locked --release --manifest-path src-tauri/Cargo.toml --bin worker --features custom-protocol
  if($LASTEXITCODE){throw 'Unable to restore CPU worker'}
 }
 $bundle='src-tauri/bundle-gpu.json'
}
$redist=Get-ChildItem "$toolsRoot\VC\Redist\MSVC\*\x64\Microsoft.VC*.CRT" -Directory | Sort-Object FullName -Descending | Select-Object -First 1
if(!$redist){throw 'Missing Visual C++ runtime'}
New-Item src-tauri/target/redist -ItemType Directory -Force | Out-Null
foreach($name in 'msvcp140.dll','vcruntime140.dll','vcruntime140_1.dll'){
 Copy-Item -LiteralPath (Join-Path $redist.FullName $name) -Destination src-tauri/target/redist
}
npm.cmd run tauri -- bundle --bundles nsis --config $bundle
if($LASTEXITCODE){throw 'Packaging failed'}
if(Get-Command pwsh -ErrorAction SilentlyContinue){
 pwsh -NoProfile -File scripts/privacy.ps1 -Mode Tree
}else{
 powershell -NoProfile -ExecutionPolicy Bypass -File scripts/privacy.ps1 -Mode Tree
}
if($LASTEXITCODE){throw 'Privacy review failed'}

